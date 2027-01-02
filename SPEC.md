# ovms-server-x

**Status:** revision "next" 11 (stage 7 security decisions of the owner, 2026-12-20, pending orchestrator commit). Revision 8 was accepted 2026-12-19. Revision 3 (accepted 2026-11-29) included Sonnet review 1 (`~/Documents/Hermes-OVMS/plan/review/spec-review-1.md`) and the owner's answers to its open questions. Revision 4 adds the Stage 0 corrections (`~/Documents/Hermes-OVMS/plan/stage-0/SPEC-corrections.md`) and the owner's 19 decisions (`~/Documents/Hermes-OVMS/plan/stage-0/QUESTIONS.md`). Revision 5 adds the Stage 1 corrections (`~/Documents/Hermes-OVMS/plan/stage-1/owner-corrections.md`) and the owner's decisions on them (`owner-decisions.md`); section 23 lists them. Revision 6 adds the stage 4 decisions of section 25 (1-22). Revision 7 adds the support, forum, vehicle access grants and Apache rules of the planning spec `~/Documents/Hermes-OVMS/plan/stage-5/SPEC-support-forum.md`, with its owner decisions of 2026-12-16 and 2026-12-17 (sections 8.4, 9, 26, 27 and 28; stages 5 and 6 in section 19). The owner confirmed the first rule of decision 22 (an owner change keeps the car) on 2026-12-18. The owner confirmed the second rule (a new install stores history) on 2026-12-18. Revision 7 also carries the orchestrator decisions on the security review sec0 (2026-12-18), listed in section 28. The owner confirmed SEC0-1 and SEC0-6 on 2026-12-18. Revision 8 (2026-12-19, stage 5 decisions and review fixes) adds the owner decisions of 2026-12-18 and the orchestrator decisions of stage 5, and writes down the behaviour that the stage 5 code has and the review `review-spec5.md` found with no rule: sections 8.4, 9.1, 11, 14, 16, 18, 26, 27 and 28. Decision 18 of section 25 (owner, 2026-12-17) makes the server functionally equivalent to the Perl server and reverses the deltas that broke that. Revision 9 (2026-12-20, doc round d1) adds the owner decisions of stage 6 as section 26.14 and section 29, and changes sections 4, 7.3, 7.5, 8.4, 10, 12, 14, 15.1, 17, 19, 26 and 27 where they disagreed. Revision 10 (2026-12-20, doc round d2) adds live imports, `forum.following.count`, `[forum] notice` and `can.delete_thread`, drops the legacy `/support/…` redirect and says where the Perl cleanup runs (sections 8.4, 12, 18, 26.6, 26.11, 26.14 and 27.3). Revision 11 (2026-12-20, stage 7 doc round d0a) adds the owner decisions on the security review sec6 as section 30 and the owner decisions on the stage 6 delta review as section 31 (doc round d0b), and changes sections 7.5, 8.1, 8.2, 8.3, 8.4, 8.6, 9.1, 9.2, 10, 11, 12, 14, 15, 18, 26.3, 26.4, 26.5, 26.6, 26.7, 26.8, 26.11, 26.12, 26.13, 26.14 and 27 where they disagreed. The orchestrator decisions O1 to O3 in section 29 wait for the owner. Decision D26 (the MP busy line) was confirmed by the owner 2026-12-20 (N12). Doc round d2 of stage 7 (2026-12-21) adds the owner decisions S1 to S3 of that day (the `site` feature, the unknown-path rule and the Following tab; sections 15.1, 18, 26.1, 26.6, 26.12, 26.14 and 27.1) and writes down the shutdown flush, the MQTT inbound bucket and the projector's per-vehicle memory (sections 7.6, 8.1 and 8.2). The prototype specification is kept on branch `main`.

**How to read this file.**

- A sentence that states what the server does is a rule, and a test checks it.
- The machine-readable interface contracts live in `docs/api/` (section 17). Where a contract and this file disagree, the contract is corrected to match this file.

## 1. What this is

`ovms-server-x` is a single, self-contained server for the [Open Vehicle Monitoring System](https://www.openvehicles.com/). It is one Rust binary with one TOML config file, and it embeds a React web UI for users and administrators.

| Interface | Used by | Status |
| :-- | :-- | :-- |
| **MP**: OVMS protocol v2, a line protocol on TCP or TLS. The app side is also carried over WebSocket at `/apiv2` | Vehicle modules; the Android, iOS and OVMS-X apps | Fixed, for backwards compatibility. Will be deprecated over time |
| **MQTT**: the OVMS protocol v3 topic convention, over MQTT 3.1, 3.1.1 and 5, on TCP, TLS or WebSocket (`/mqtt`) | Vehicle modules, apps, Home Assistant and other IoT clients | Topic convention fixed. MQTT 5 features (topic aliases first) save bandwidth. This is the long-term vehicle uplink |
| **HTTP API v1**: `/api/<fn>`, also served at `/api/v1/<fn>` | Existing scripts and apps, OVMS-X | Fixed. May only be extended or fixed in backwards-compatible ways |
| **HTTP API v2**: REST at `/api/v2`, plus the same operations as JSON-RPC 2.0 over WebSocket at `/api/v2/ws` | The web UI, new app transports, scripts | New. This is where completeness is focused. It can still change until it is released |

Three optional features, **site** (the home page and the landing pages), **forum** (public discussion, write for signed-in users) and **support** (private support tickets), are built in only when the binary is built with the Cargo features `site`, `forum` and `support`. All three are off by default (section 26.1). Their pages are pages of the web UI, which is the whole website of openvehicles.com (section 15.1), and the forum and support pages use v2 JSON operations (section 26.3). Vehicle access grants (section 8.4) are core and are in every build.

All interfaces read from, and write to, **exactly one live store** (sections 6 and 7) through a publish/subscribe core. Vehicles and apps can therefore move from MP to MQTT one at a time.

The project is licensed under the MIT licence (`LICENSE` at the repository root), as the firmware is. Every contract in `docs/api/` carries it.

This is an open-source community project. When two designs both work, choose the simpler one. Security is essential, but it must stay within what a hobbyist can operate. Use standard, well-proven libraries. Write our own code only where no library fits: the MP protocol, the metric mapping, and the topic access rules.

## 2. Goals and non-goals

**Goals**

- Replace the Perl server ([`Open-Vehicle-Server`](https://github.com/openvehicles/Open-Vehicle-Server)) without requiring changes to existing modules or apps.
- Let a vehicle use MP, MQTT or both. Every app interface sees the same vehicle, the same commands and the same notifications.
- Handle anywhere from 1 to about 10,000 concurrent vehicle and app connections in one process.
- Behave as the Perl server does wherever a module, an app or a script can notice it (owner, 2026-12-17; section 25 decision 18).
- Keep live metrics in memory. The last record of each type per vehicle is also kept in the CoreStore, so apps and HTTP v1 show the last known car after a restart or a long sleep, as the Perl server did (section 7.6). (Reversed 2026-12-17: Perl parity; section 25 decision 18.)
- Store OVMS historical records: MP `H`/`h`, and their v3 equivalent, MQTT `notify/data`.
- Support SQLite and MySQL/MariaDB, for both the core database and history.
- Use standard authentication: Argon2id passwords, JWT access tokens, rotating refresh tokens, API keys, passkeys (WebAuthn), TOTP, and sign-in through external OpenID Connect providers (Apple, Google, Microsoft and others).
- Keep every legacy login on its legacy interface.
- Reload config, certificates and log levels while running, without dropping any connection.
- Log clearly and configurably to STDOUT (section 13).
- Keep the demo car (section 16).
- Let a vehicle's owner give another user time-limited access to that one vehicle, and show the owner what that user, and any admin, does on it (section 8.4).
- Offer, as build-time options, a support-ticket system and a forum inside the server (section 26), for www.openvehicles.com behind Apache (section 27).

**One website, one binary.** The website of www.openvehicles.com (landing pages, forum, support, My OVMS) is the React web UI embedded in this binary (section 15.1). The landing pages are the `site` feature, the forum and support the `forum` and `support` features (section 26.1). There is no separate static site and no `openvehicles-www` repository.

**Dropped.** Do not build any of these, and do not leave hooks for them:

- PostgreSQL and TimescaleDB.
- An external MQTT broker, `/mqapi` and `/file` (owner, 2026-12-17; section 25 decision 18).
- Redis or any other cache backend.
- Running more than one process.
- An object store.
- An external token issuer, or a full OAuth 2.0 authorization server.
- Server-to-server replication (`MP-S`, `R`/`r`).
- MP auto-provisioning (`AP-C`). It was never used, so it is not required (owner, 2026-12-17; section 25 decision 18).
- MP paranoid mode is **not** dropped any more: `E` messages are stored and relayed unread (section 8.1). (Reversed 2026-12-17: Perl parity; section 25 decision 18.)
- Database migration tools, with one exception: the one-shot `ovms-server-x import-perl` command (section 18). Admin import of legacy Drupal password hashes through `users.create` is also possible (section 9.1).
- The `xterm` terminal.

## 3. Reference systems

| Piece | Local checkout | Role |
| :-- | :-- | :-- |
| Perl server | `~/Documents/ovms/Open-Vehicle-Server` (`v3/server/ovms_server.pl`, `plugins/system/OVMS/Server/*.pm`) | Compatibility oracle for MP and HTTP v1. It never terminated MQTT |
| Module firmware | `~/Documents/ovms/Open-Vehicle-Monitoring-System-3/vehicle/OVMS.V3` | `components/ovms_server_v2` (the MP client), `components/ovms_server_v3` (the MQTT client), `main/metrics_standard.{h,cpp}`, and (repository root) `docs/source/userguide/metrics.rst` |
| Android app | `~/Documents/ovms/Open-Vehicle-Android` (`ApiTask.kt`) | MP app client: `MP-A 0` on port 6867 |
| iOS app | `~/Documents/ovms/Open-Vehicle-iOS` (`ovmsAppDelegate.m`) | MP app client: `MP-A 0` on port 6867 |
| OVMS-X app | `~/Documents/ovms/OVMS-X` | Pluggable transport. MP over WebSocket today; HTTP or MQTT later |
| nbx-server | `~/networkbox/git/nbx-server` | **Reference only.** It is the model for the design of the HTTP v2 API and its WebSocket, the documentation standard, the UI look and the log format. No code, CSS, token values or text is copied from it |
| Prototype | branch `main`, `~/Documents/ovms/Open-Vehicle-Server-X` | Code to reuse (our own): the MP codec, crypto and metric tables, the demo car, fixtures and the push payload builders |
| Compatibility inventory | `~/Documents/Hermes-OVMS/plan/research/D-compat-inventory.md` | Legacy facts, with file:line references (cited below as "D §n") |

## 4. Settled decisions

1. **Rust and Tokio. One process, one binary, one TOML config file.** Certificates and keys live outside the config and are referenced by path.
2. **One core, many adapters.** The MP, MQTT, HTTP v1 and HTTP v2 adapters never call each other. Each one publishes to the core and subscribes to it.
3. **Exactly one live store, in MQTT form.**
   - The core's `LiveStore` holds every metric under its MQTT topic, `ovms/<user>/<vehicle>/metric/<path>`, as a string with `updated`, `source` and `stale`.
   - It also holds each user's other retained topics, outside `…/metric/`.
   - The MQTT broker uses this same store as its retained-message storage, through a thin adapter in `ovms-mqtt`, so no second copy exists.
   - `LiveStore::set` is only a storage primitive. **The core's `apply()` is the only operation that announces changes.**
   - MP records, v1 JSON and v2 JSON are rendered from the store when they are needed.
   - Change events, delivery queues and rendered frames are transient and bounded. They are not stores.
4. **Live data is in memory; the last record of each type is also persisted.** Metrics and presence live in memory and are not persisted, except that one record per type per vehicle, and the per-vehicle state that goes with it, is written to the CoreStore by a write-behind task and loaded at start (section 7.6). The hub keeps the last 50 notifications in memory. When `[history] backend` is not `none`, every delivered notification is also written to the history store through the bounded `H` queue, and survives a restart (sections 7.3, 7.5 and 26.14). Nothing on the publish path touches the database. (Reversed 2026-12-17: Perl parity; section 25 decision 18.)
5. **SQL holds the registry and history.** `CoreStore` and `HistoryStore` run on SQLite or MySQL, through `sqlx`.
6. **Libraries rather than hand-rolled code.** Agreed list:
   - axum and tower-http
   - rustls
   - rmqtt (section 8.2)
   - sqlx
   - argon2
   - jsonwebtoken
   - webauthn-rs
   - governor
   - tracing and tracing-subscriber
   - figment
   - lettre
   - reqwest

   **Additions confirmed by the owner:**
   - `tokio-rustls`
   - `openidconnect`
   - `totp-rs`
   - `rust-embed`
   - `toml`
   - `chacha20poly1305` (encrypting secrets at rest)
   - `proxy-header` (PROXY protocol)
7. **MQTT 5 is required.** It runs alongside 3.1 and 3.1.1 on the same listener, with topic aliases in both directions.
8. **Backwards compatibility is a contract.** MP, the MQTT convention and HTTP v1 behave as section 8 describes. v1 may only be extended or fixed compatibly. HTTP v2 follows public standards.
9. **Plaintext listeners stay on by default** (6867, 6868, 1883). Redirecting HTTP to HTTPS is an option, and off by default.
10. **API contracts are machine-readable only.** OpenAPI 3.1 and AsyncAPI 3.0 YAML are the single source. HTML is generated from them and is not committed.
11. **Code is indented Whitesmiths style with two spaces,** in Rust and TypeScript. Never run stock `rustfmt` or Prettier over the tree.
12. **Logs go to STDOUT.** Levels can be set globally, per component and per vehicle or user, and all of them hot-reload.
13. **When options are otherwise equal, simplicity wins.**

## 5. Ports and listeners

Every listen address is configurable. A listener whose address is empty is not opened.

| Default | Transport | Served |
| :-- | :-- | :-- |
| `0.0.0.0:6867` | TCP | MP; MP over WebSocket (`GET /apiv2`) |
| `0.0.0.0:6870` | TLS | MP; MP over WebSocket (`GET /apiv2`, used by OVMS-X) |
| `0.0.0.0:6868` | HTTP | HTTP v1, HTTP v2, the web UI, `/api/v2/ws`, MQTT over WebSocket (`/mqtt`) |
| `0.0.0.0:6869` | HTTPS | The same services as 6868 |
| `0.0.0.0:1883` | TCP | MQTT 3.1, 3.1.1 and 5 |
| `0.0.0.0:8883` | TLS | MQTT 3.1, 3.1.1 and 5 |

- **HEAD.** Every `GET` route of the HTTP listeners also answers `HEAD`, with the same status and headers and no body (RFC 9110). Before this rule `HEAD /` answered `404` while `GET /` answered `200`; uptime monitors use `HEAD` (owner, 2026-12-19).
- **TLS.** Every TLS listener uses the one certificate chain and key in `[tls]`. A reload applies to new handshakes only.
- **MP first line.** On either MP port the first line decides how the connection is handled: `MP-<letter> …` is MP, and `GET /apiv2 …` is a WebSocket upgrade (section 8.1).
- **MQTT over WebSocket.** `/mqtt` on the HTTP listeners is an RFC 6455 upgrade with subprotocol `mqtt` and binary frames. axum performs the upgrade, and the resulting byte stream is handed to rmqtt exactly as a TCP stream would be (section 8.2). Authentication and access rules are the same as on 1883/8883.
- **Deployment behind Apache (openvehicles.com).** There, Apache owns ports 80, 443 and the public 6868 and 6869, and ovms-server-x listens for HTTP on `127.0.0.1:6868` only, with no HTTP TLS listener. MP (6867, 6870) and MQTT (1883, 8883) stay on ovms-server-x as in the table. Section 27.5 has the settings. Every other deployment keeps the defaults of the table.
- **PROXY protocol.** The MP and MQTT listeners accept PROXY protocol v1/v2, and the HTTP listeners accept `X-Forwarded-For`, but only from addresses in `[server] trusted_proxies`. When the peer is not trusted, its socket address is used. A trusted peer that sends no PROXY header, or one that cannot be parsed, is also taken at its socket address, and the bytes it sent are passed on to the protocol unchanged. A header that is incomplete after the read timeout, or longer than 64 KiB, closes the connection.

## 6. Architecture

```text
                  ┌──────────────────────────── Core ─────────────────────────────┐
MP adapter   ◀──▶ │ LiveStore  (topic-keyed; per-user, per-vehicle index)          │ ◀── rmqtt RetainStorage adapter
MQTT adapter ◀──▶ │ apply(change) → LiveStore::set → per-vehicle change broadcast  │
HTTP v1      ◀──▶ │ Vehicle hub (presence, app peers, recent notifications)        │
HTTP v2 / WS ◀──▶ │ Command router (authorize, queue, correlate, timeout, audit)   │
Demo car     ───▶ │ Notification fan-out · History writer · Registry cache         │
                  └──────┬────────────────────────────────────┬───────────────────┘
                         ▼                                    ▼
                 CoreStore (SQLite | MySQL)        HistoryStore (none | SQLite | MySQL)
```

### LiveStore

- **Location.** `LiveStore` lives in `ovms-core` and has no dependency on rmqtt.
- **Layout.** It is a map per user and then per vehicle. Each vehicle holds:
  - a `BTreeMap` from metric path (the part after `metric/`) to its entry;
  - a small map of the vehicle's other retained topics.

  Retained topics that sit directly under a user (`ovms/<u>/<x>` where `<x>` is not a vehicle) are in a per-user map.
- **Entries.**
  - A **metric** entry is `{value, updated, source, stale}`.
  - Any **other** entry keeps the full retained publish: payload (at most 16 KiB), QoS, content type and user properties.
- **Writes.** `LiveStore::set(topic, entry)` stores or deletes. It never announces anything.
- **Changes.** The core's `apply(change)` is the only writer that announces. It validates the change and calls `set`. It then sends one change event on the vehicle's broadcast channel: `Metrics{set, del}`, `Presence`, `Notification` or `CommandResult`.
- **Lookups.** Reads by topic filter use the per-user structure. The user segment is always literal (enforced by the access rules), so a read only touches that user's vehicles. A `#` under a vehicle is a range scan.
- **Locking.** Locks are `std`/`parking_lot` and are never held across `.await`. Nothing on the publish path touches the database.

### Vehicle hub and subscribers

- **Hub.** A `VehicleHub` is created when a vehicle first has an uplink, an app peer or a subscriber, and dropped when it has none of these and its metrics have been forgotten. It holds:
  - presence (section 7.2);
  - the last 50 notifications;
  - a `tokio::sync::broadcast` channel with capacity 128.
- **Subscribing.** A subscriber takes one snapshot, then applies `Metrics{set,del}` events incrementally to a keyed map. It takes a new snapshot only on `Lagged` or `Resync`, or, for registry-backed documents, on registry change events. There are no timers except the `server.get` counters. Registry-backed lists wake only on the events that change them (apps: presence; notifications: notification; command monitor: command result), never on metrics.
- **No unbounded queues** exist anywhere in the core.

### Registry cache

An in-memory copy of users, vehicles, ownership, enabled flags and revoked credentials. It is loaded at startup and updated by every CoreStore write. Hooks and access checks use it, and never the database.

Logins use it too. A device or v1 login looks the user and the vehicle up in the registry. The store is read only for the Argon2 hash, on a credential-cache miss (section 9.2). The registry holds the sealed (encrypted) vehicle password, so an MP login does not read the store. A v1 cookie resume reads the registry only.

### Commands

- **What a command is.** One core object, whichever interface it arrived on: `id` (a UUID version 7), requester principal and `interface`, vehicle, body (section 7.4), timeout, and state (`pending`, `completed`, `failed` or `expired`) with the module's `result` (0–3) and `output`.
- **Delivery.** The router delivers it to the live uplink and returns the result to the requester only. Every command is audited.
- **MP uplinks.** MP replies carry no id, so an MP uplink gets **one command at a time per vehicle**. Up to 8 more wait, in order. This is the Perl server's FIFO rule, including holding the queue head until the last line of the multi-line codes 1 and 3 (D §4.1). In the command output every line of these two lists is `<number>,<count>,<value>`, as on the MP wire, so an empty value keeps its place. Unlike Perl, an error result (`result` not 0) on code 1 or 3 removes the head, so one failed listing cannot misroute every later reply (`ApiV2.pm:1112-1117`).
- **MQTT uplinks** carry ids and run up to 8 commands in parallel.
- **Uplink drop.** A pending command stays pending when its uplink drops, and ends `expired` at its timeout. Deleting a vehicle or its owner fails that vehicle's pending and queued commands at once (state `failed`, output `vehicle deleted`), and they are audited.
- **Rate limits** apply per principal and per vehicle (section 14).

### Concurrency

- Everything is async on the multi-threaded Tokio runtime.
- CPU-heavy work runs in `spawn_blocking`, behind a semaphore: Argon2id, Drupal SHA-512 and WebAuthn verification.
- No `std::thread` is spawned.
- A panic in a connection or request handler is caught, logged at ERROR with `conn`, and closes that connection only. A panic in a listener or background task stops the process.

## 7. Unified data model

### 7.1 Metrics

**Name and topic**

- The topic is `ovms/<username>/<vehicle_id>/metric/<path>`. The metric name is `<path>` with `/` replaced by `.`.
- Path segments must match `[A-Za-z0-9_-]+`. A publish to any other topic under `metric/` is refused by the access rules.
- `<username>` is the account's canonical name (section 9.1); stored and projected topics always use it. On MQTT, a case variant of the principal's own username or own vehicle id is rewritten to the canonical spelling (section 8.2). Usernames are immutable. Moving a vehicle to another owner keeps its live metrics and records, and moves its retained state from `ovms/<old>/<v>/` to `ovms/<new>/<v>/` (section 9.1; decision 22).
  - In a topic, a `+` in a username is written `%2B`, because a topic name may not hold `+` (MQTT 3.1.1 section 3.3.2). Every other allowed character, a space and `@` included, is written as it is. The server reads `%2B` or `%2b` in the username segment back to `+`. A name never holds `%`, so this is unambiguous (section 9.1). Vehicle ids never need encoding. A username is never `+`, `.` or `..`, and a vehicle id is never `.` or `..` (section 9.1), so no topic level is a wildcard or a path step.

**Standard and custom metrics**

- The standard names are the 207 `MS_*` names in firmware `main/metrics_standard.h`: 198 typed metrics plus 9 aliases. Where firmware and OVMS-X names differ, the firmware name wins.
- Custom metrics (`x<vehicle>.…`) keep their raw names.

**Value**

- A value is a UTF-8 string of at most 4096 octets, in the firmware's `AsString` form:
  - native units (km, km/h, °C, kPa);
  - booleans as `yes`/`no`;
  - vectors comma-joined;
  - decimals as the firmware prints them.
- A longer value is cut at a UTF-8 boundary and counted in `server.get`.
- `server.get` carries three counters: `values_truncated`, `records_dropped` and `entries_refused`.
  - They count since the process started. A restart sets them to 0. A configuration reload does not. They only ever go up.
  - Each event adds exactly 1, whatever the interface (MP, MQTT, HTTP or WebSocket) and whether or not the log line is rate-limited.
  - `values_truncated` counts values cut at 4096 octets.
  - `records_dropped` counts records the server received and did not keep. There are two kinds of site:
    - an MP record whose code is not `[A-Za-z0-9]` (section 7.1, MP canonical form);
    - a history record that was not stored, because its `data` is over 65,535 bytes (section 10), because the HistoryStore write failed, or because the `H` write queue was full (section 7.5). A record that is dropped because `history.backend = "none"` is not counted: that is the configured behaviour (section 7.5).
  - `entries_refused` counts new entries the live store did not create because of a limit. There are four sites:
    - `limits.metrics_per_vehicle` refuses a new metric name;
    - `limits.live_entries_total` refuses a new metric or retained topic;
    - a retained publish over `limits.retained_payload_bytes` is refused for its size (owner answer 4, 2026-12-16);
    - `limits.retained_topics_per_user` or `limits.retained_bytes_per_user` refuses a retained topic outside `…/metric/` (section 14).
  - An update to an existing entry is never a refusal. The refusals are still logged as in the limits table below.

**Limits**

| Limit | Default | When exceeded |
| :-- | :-- | :-- |
| `limits.metrics_per_vehicle` | 2048 | A new name is refused, logged at most once per hour |
| `limits.module_summaries_per_vehicle` | 5 | Stored module summaries per vehicle, 1 to 100 (section 8.6) |
| `limits.vehicles_per_user` | 0 (no limit) | `0` means no limit, as in Perl, which had none. A positive number applies to registration, to admin-created vehicles and to a change of owner (reversed 2026-12-17: Perl parity; the default was 10) |
| `limits.live_entries_total` | 5,000,000 | New entries are refused, logged |
| `limits.retained_topics_per_user` | 10,000 | Counts topics outside `…/metric/` |

At 10,000 vehicles with about 250 metrics each, the store uses roughly 400 MB.

**Deletion and staleness**

- An empty retained payload deletes a metric.
- When the module uplink drops, the vehicle's metrics are marked `stale` but kept.
- After `metrics.forget_after` (default 7 days) offline, the metrics that no MP record carries are deleted. The metrics that feed an MP record (the field tables of section 8.1, the `v2.*` metrics and the stored paranoid records) are kept, stale, until the vehicle is deleted or the module sends new data, because they are the last known car (section 7.6). The Perl server never expired them. (Reversed 2026-12-17: Perl parity; section 25 decision 18.)
- Changing a vehicle's owner moves everything under `ovms/<old>/<v>/` (metrics, presence and the vehicle's other retained topics) to `ovms/<new>/<v>/` in one step, and the old prefix holds nothing of that vehicle afterwards. Nothing is purged. The limits of section 14 count against the new owner's retained topics and bytes; a topic that no longer fits is dropped and counted in `entries_refused`. (Section 25 decision 22.)
- Deleting a vehicle, or its owner, purges everything under `ovms/<u>/<v>/`, deletes the vehicle's persisted records and disconnects that vehicle's sessions. Deleting a user also purges `ovms/<u>/`.

**MP canonical form**

- **Unpacking.** When an MP record is unpacked, every field becomes the firmware's `AsString` form:
  - distances and speeds are converted to native km and km/h, using the record's `units` field. The one exception is D index 8 (`v.p.speed`): firmware sends it unconverted (`ovms_server_v2.cpp:1852`), so it is never converted;
  - tenths become decimals;
  - hex `drivemode` becomes its integer;
  - the inverted stale flags are normalised;
  - bit fields become individual `yes`/`no` metrics.
- **Fields with no metric.** These are kept as metric `v2.<code>.<index>`:
  - S indices 1 (units, which is also read for the conversion below), 10, 13, 14, 17, 20, 24–26, 30 and 31;
  - D indices 2, 12 and 13;
  - F index 3;
  - W index 8.
- **Records with no field table.** These are kept as metric `v2.<code>` and hold the raw record. The `v2.*` metrics exist only to render MP records again: they are not published to MQTT (no MQTT module sends them) and not listed by `vehicle.metrics.list` or its stream, so the web UI's Metrics tab does not show them (owner, 2026-12-19). This covers `V` and any other code. The code must match `[A-Za-z0-9]`. Any other code is dropped and counted.
- **Rendering.** Records are rendered in the module's own units, as the Perl server relayed them (`ApiV2.pm:1228-1231`). The unit is field 1 of the module's latest `S` record (`v2.S.1`, `K` or `M`; `K` until an `S` has arrived), and it is persisted (section 7.6). With `M`, the distance and speed fields that unpack converts are converted back to miles and mph with the inverse of the unpack conversion, rounded to the resolution the module sent, and index 1 of `S` is written `M`. Android and iOS take their distance unit from that field, so a miles user sees miles. D index 8 is never converted, as on unpack. HTTP v1 renders the same way (section 8.3). MQTT metrics and HTTP v2 stay native (km, km/h). (Reversed 2026-12-17: Perl parity; section 25 decision 18.) A field that can be derived is derived:
  - S 13 from `v.c.state`;
  - S 14 from `v.c.mode`;
  - S 20 from `v.c.duration.*`;
  - S 31 from `v.b.power`, negated, and only while charging; otherwise `0` (`ovms_server_v2.cpp:1270`).

  Otherwise rendering uses the `v2.*` value, or `0` when there is none (V3 firmware sends 0).
- **Paranoid records.** An `E` message is never unpacked (section 8.1).
- **Testing.** Fixture tests compare `render(unpack(x))` with `x` **numerically**, not byte for byte, for `K` and for `M` records. For `M` the result must equal the integer or decimal text the module sent, at that field's own resolution. `v2.*` fields must match exactly.

**Labels.** The names, types, units and labels of the 207 standard metrics are in `docs/api/metrics.json` (section 33.10). The web UI reads that file. API items carry no label.

### 7.2 Presence

**What the hub records**

- The module uplink:
  - kind `none`, `mp` or `mqtt`. An in-process uplink (the demo car) reports kind `mp` with no address;
  - connect time and last-message time;
  - disconnect time: when the last module session ended (`null` while connected and for a vehicle that never connected). It is kept with the persisted vehicle state (section 7.6), so it survives a restart (section 25 decision 19);
  - for MP, also the peer address.
- App peers, each with:
  - interface `mp`, `mp-ws`, `mqtt`, `http-v1` or `ws-v2`;
  - kind: `app` or `web`. `web` is a `ws-v2` socket opened with the query parameter `client=web` (`GET /api/v2/ws?client=web`), which the web UI sends. Every other peer is `app`. Other values of `client` are reserved and an unknown value is ignored (the peer is `app`). A web peer is a full app peer: it counts in the app count that the module gets in `Z<n>` and in the app-connected notifications, so the module reports more often while a browser is open. Only the label differs. For a web peer the client name is `OVMS web UI` and the client version is the server version;
  - for a `ws-v2` peer, the `User-Agent` of the upgrade request, cut at 256 characters like any peer text (section 13);
  - client name and version, when the client sent them (the `User-Agent` product for `ws-v2` and `http-v1`, the client id prefix for `mqtt`; an `mp` app's login line names no client, so its first push registration names it from the push type: `iOS app (apns)`, `Android app (fcm)` or `(gcm)`, otherwise `App (<type>)`, owner 2026-12-19); empty when unknown, and cut to 128 characters like any peer text (section 13);
  - address (the remote address after trusted proxies). `vehicle.apps.list` shows it to the vehicle's user for their own vehicle and to an admin for every vehicle, and to nobody else;
  - connect time and last-message time.
- HTTP v2 REST callers are not app peers. Only `ws-v2` sockets are, and `Z` ignores everything else. A `ws-v2` socket becomes an app peer of a vehicle only through a subscription to `vehicle.metrics.list` or `vehicle.command.get` of that vehicle. A `vehicles.list` subscription never does, with or without `metrics` (section 33.5).

**How each interface sees it**

- **MP apps** receive `Z1` or `Z0` (module online or offline).
- **MP modules** receive `Z<n>`: the number of app peers on every interface, batch clients excluded.
- **MQTT**: when a module drops without a clean disconnect, the module's will (`metric/s/v3/connected` = `no`) publishes it. The server writes `s/v3/connected` only on behalf of an MQTT module that has timed out, exactly as the will would. The server owns `metric/s/v2/connected` for MP modules.
- **HTTP v1** uses the `v_*_connected` counts. **HTTP v2** uses the `connection` object.

**Telling a v3 module that apps are watching.** The firmware only publishes quickly while it sees `client/+/active` peers (D §3).

- While at least one non-MQTT app peer is attached to a vehicle whose uplink is MQTT, the server publishes `ovms/<u>/<v>/client/ovms-server-x/active` = `1` at least every 60 s.
- It publishes `0` when the last such peer leaves.
- On the first attach it also publishes `client/ovms-server-x/request/metric` = `*`.

**Dual uplink (MP and MQTT from the same vehicle).** Firmware may run both clients.

- While an MQTT uplink is up, an MP module session is still accepted, so it does not keep retrying. However:
  - its metrics are ignored (logged once at INFO);
  - commands go to the MQTT uplink;
  - the vehicle counts as online through MQTT.
- When the MQTT uplink drops, the MP session becomes the uplink again.

### 7.3 Notifications

**Sources.** MP `P<type><text>` and MQTT `notify/{info,error,alert}/<subtype>` both become one core notification: `{type: info|error|alert, subtype, text, at}`.

**Delivered to:**

- push registrations;
- MP apps, as `P`;
- MQTT, on the `notify/…` topic. For MP modules, the server publishes it. An MP notification has no subtype, so the topic segment is `-` (`notify/<type>/-`). The same segment is used when a subtype is not a valid topic segment;
- WS v2 subscribers;
- the history store, when `[history] backend` is not `none` (History, below).

Notification text is limited to 4000 characters (`vehicle.notify.send`).

**Filtering and expansion**

- A notification of type `error` (MP `PE`, or `notify/error`) whose text contains a colon, one whitespace character and `DMC:` is dropped (`Push.pm:85-86`).
- `PE` texts of the form `<vehicletype>,<code>,<data>` are expanded with the VECE tables, as Perl did (`Push.pm:60-75`, `VECE.pm:60-90`). Perl loaded `vece/*.vece` in its default plugin list.
  - **Files.** The Perl files `o2.vece`, `tr.vece` and `va.vece` ship unchanged in `vece/` at the repository root and are embedded in the binary (`include_str!`). `tr.vece` has the 405 Tesla Roadster codes. `o2.vece` and `va.vece` hold only their section header today. An optional `[notify] vece_dir` reads every `*.vece` file of a directory instead, in file-name order; a later file adds to or replaces an earlier section and code.
  - **Text format.** INI, as Perl `Config::IniFiles` reads it. A section `[<VEHICLETYPE>]` (case-sensitive, for example `[TR]`), then one line `<code>=<text>` per error code, a decimal integer. Blank lines are allowed, and lines that start with `;` or `#` are comments. The text may hold `%d`, which takes `<data>` as a decimal integer, and `%%`, a literal percent sign.
  - **Lookup.** Try the section named by `<vehicletype>` for `<code>`. If it is missing, drop the last character of the type and try again, until the type is empty. A hit gives `Vehicle Alert #<code>: <text>`. No hit gives `Vehicle Alert Code: <vehicletype>/<code> (<data as 8 hex digits>)`.
  - A `PE` text that is not `<type>,<code>,<data>` with a decimal code and data is passed on as it is. (Perl built a garbage `Vehicle Alert Code` line from it.)
- Notifications from a module are never rate-limited, as in Perl. Only `vehicle.notify.send` has a cap (section 14). (Reversed 2026-12-17: Perl parity; section 25 decision 18.)
- The drop and the expansion happen once, in the core, before any fan-out. MP apps therefore receive the prepared text as `P`, not the module's raw line. (Perl did both only for push; MP apps got the raw `P`.)

**History.** Notifications are not only in memory (owner, 2026-12-20; section 26.14 has the rules).

- With `[history] backend` other than `none` and `[history] notification_days` above 0, every notification that is delivered is also written to the history store as a record of type `*-Log-Notification`. The data is `<letter>,<text>`, with `A` for alert, `I` for info and `E` for error. The record number is a per-process counter from 0 to 65535 (Perl, `Push.pm:79-86`).
- The id of the notification (`<unix seconds>-<record number>`) is decided before the push job is queued, and the push carries it (section 33.2).
- The write follows the drop and the expansion above, so a notification dropped by the `DMC:` rule is not stored. Perl stored it, because its write ran before the drop (decision O2 of section 29).
- The subtype is stored in its own column, not in `data` (section 33.7).
- `vehicle.notifications.list` reads these records (section 8.4).

### 7.4 Commands

- **Command body.** Either `{"text": "<console command>"}` or `{"code": <n>, "params": "<csv>"}`. HTTP v2 also takes `{"name": "<name>", "args": {…}}`, which the server turns into a code command (section 33.8).
- **MP module.**
  - A text command is sent as `C7,<text>`.
  - A code command is sent as `C<code>,<params>`.
  - The reply `c<code>,<result>[,<output>…]` maps result `0` to `completed`, `1` to `failed`, `2` to `failed` (unsupported) and `3` to `failed` (unimplemented).
- **MQTT module.**
  - **Result.** An MQTT module's response has no result code. For a code command (translated through the table below), a response whose text begins with `Error:` maps to result `1` (`failed`; an MP app gets `c<code>,1,<output>`), otherwise result `0`. A text command (code `7` or `{text}`) always completes with result `0` and the raw output, as firmware v2 `C7` does. The `Error:` convention is firmware's (`vehicle_shell.cpp`).
  - A text command is published to `ovms/<u>/<v>/client/ovms-server-x/command/<id>`. The module's reply arrives on `…/client/ovms-server-x/response/<id>`, which the server receives through its publish hook.
  - A code command uses the translation table in `docs/api/mp-v2.asyncapi.yaml`, which maps a code to `<text> <params>`. The table is checked against firmware `v2.cpp:449-808`. Code `7` is its own text. Code `24` (homelink) with button index 0–2 becomes `homelink <index+1>`; a missing or larger index is answered `c24,3`. Any other code with no verified text is answered `c<code>,3` straight away.
- **No module uplink.** A command for a vehicle with no module uplink is not queued. An MP app gets `c<code>,1` at once (Perl drops it silently, `ApiV2.pm:1086-1095`). HTTP v2 answers `409 vehicle_offline`. An MQTT app gets `ERROR: vehicle offline` at once on `client/<cid>/response/<id>`.
- **MQTT app answers.** The server answers an MQTT app command on `client/<cid>/response/<id>` with one of these texts: `ERROR: vehicle offline`, `ERROR: forbidden` (the session may not command, e.g. an API-key session without `command` permission, or the vehicle is not one this session may command), `ERROR: invalid id` (the client id or correlation id is outside the contract), `ERROR: duplicate id` (that correlation id is already open), `ERROR: rate limited`, `ERROR: queue full`, and `ERROR: expired` (no module response within the command timeout). The server's strings are upper-case `ERROR: `. Firmware's own failures print `Error: …` (mixed case, `vehicle_shell.cpp`).
- **Unsolicited replies.** A `c` line from an MP module with no command waiting for it is relayed to every app and batch session of that vehicle, as Perl does (`ApiV2.pm:1130-1134`). No command record is made. This carries the second `c41` (the USSD text) and the late `c8` (script) replies, and any reply that arrives after the 30 s timeout. (Reversed 2026-12-17: Perl parity; section 25 decision 18.)
- **Answered by the server.** MP codes `30`, `31` and `32` are answered from the core and the history store, as the Perl server does. `C30` reads the `*-OVM-Utilisation` records that the server writes (section 7.5). `C32` returns every matching row up to 10,000 (it was 1000); Perl had no cap, and 10,000 is the query limit of `/api/historical`.
- **Redaction.** In logs, the audit, and the command view, the command is stored in full and only the secret value is replaced with `***`. Matching is case-insensitive, after leading whitespace, per line. The console accepts a unique abbreviation of each word (`ovms_command.cpp:200`, `FindUniquePrefix`), so the first word matches `lock`, `unlock`, `valet` or `unvalet` as a prefix, and `config set` matches when the first word is a prefix of `config` and the second a prefix of `set`. For those verbs the value is the second word onward (`lock ***`, `l ***`, `UNL ***`). For `config set` the value is the fifth word onward, so the parameter and instance stay (`config set vehicle id ***`, `conf set password server.v3 ***`); a four-word line hides its fourth word; a line with no value (`lock`, `config set foo`) is unchanged. Whitespace between kept words is kept as typed. Codes `2` and `4` hide the value after the first comma and keep the key (`ovms_server_v2.cpp:465-477`, `:502-514`). Codes `20`–`23`, `40`, `41` and `49` hide the whole parameter (`:680-715`, `:754-755`, `:757-763`, `:783-790`): the PIN, the SMS number and text, the USSD code, the AT command. The code is always kept (`C40,***`). Code `24` (a button index) is not secret and stays. Audit text and the stored command view are limited to 512 characters; log lines cut redacted peer text at 128 characters (section 13).
- **Module output.** The module's reply text is stored raw in `command_audit.output`. It is not redacted, so output such as `config list` can contain secrets. Only parameters and command text are redacted (above).
- **Safe retry.** An HTTP v2 caller may add `client_ref` to the body, so that a repeated request sends one command (section 33.4).
- **Timeout.** 30 s by default; on expiry an MP app gets `c<code>,1,expired`. Rate-limited, forbidden and queue-full answers are `c<code>,1` with no text. Codes 30–32 are subject to the access check and the command rate limit. Android has no reply timer (`ApiTask.kt:212` is a write lock) and iOS has none (`ovmsAppDelegate.m:1329`); OVMS-X gives up after 10 s (`ovmsv2api.ts:22`). The server keeps 30 s.

### 7.5 History

- **Recording.** MP `H`/`h` and MQTT `notify/data/<subtype>/<id>/<age>` become records `{vehicle, type, record_number, timestamp, lifetime, data}`. For MQTT the record is the payload, `<type>,<recno>,<lifetime>,<data>`, cut at the first LF (`ovms_notify.cpp:469`). The topic only routes it: `<age>` (negative seconds) gives the timestamp, now + `<age>`. For MP the timestamp is the server clock when the record arrives, and expiry is that time plus `lifetime`.
- **`h` acknowledgement.** `h` is acknowledged with `h<ackcode>`. An `h` record is written inline, before the ack. A record that is too short to store is logged at WARN and dropped, and the ack is still sent whenever the ack code could be read, as in Perl (`ApiV2.pm:1203-1214`), so a module does not resend the same bad row for ever.
- **Keys and timestamps.** A history row is unique on (vehicle, type, record number, timestamp), and the timestamp has whole-second resolution, as in Perl (`ovms_server.sql`, primary key of `ovms_historicalmessages`). A second write with the same key replaces `data` and the expiry. This holds for every writer below.
- **Message log (`log.history`).** With `history.log_records_seconds` above 0 (default 86400, the Perl default conf; `0` = off), every record that a module sends, except `L` (location, section 33.6), is also written as a history row: type = the record code (`S`, `D`, …), record number 0, `data` = the raw payload as the module sent it, expiry = now + that many seconds (`ApiV2.pm:1229-1231`). It covers the stored codes only, not `g H h P p E c C A a`. It goes through the `H` queue. Android's 12 V battery screen reads it with `C32,D`. (Reversed 2026-12-17: Perl parity; section 25 decision 18.) **Deliberate difference from Perl:** the server writes no `L` row, so it keeps no location history (section 33.6); a script that reads `L` rows of new traffic gets none.
- **Metric samples.** With `[history] sample_minutes` above 0 (default 15), the server writes `*-OVM-Metrics` records of chosen slow metrics (section 33.6). They are ordinary records and go through the `H` queue below.
- **Utilisation.** The server counts the bytes of every MP line it receives and sends per vehicle, per client type, in both directions, as Perl did (`line length + 2` per line, `ApiV2.pm:422,550,640,861,915`; `DbDBI.pm:198-209`). Client type `C` is the module, `A` is an app. A batch client is not counted. Once a minute (`DbDBI.pm:94-137`) each counter with a non-zero total is added to four `*-OVM-Utilisation` rows of the current UTC day: record 0 = bytes the module received, 1 = bytes the module sent, 2 = bytes apps received, 3 = bytes apps sent. The timestamp is `YYYY-MM-DD 00:00:00` UTC and a second write on the same key **adds** to `data` instead of replacing it. Each day's row is kept for 90 days (owner 2026-12-17), so `C30` and the Android Cellular Stats screen show a real history. Perl expired it at the next UTC midnight (`DbDBI.pm:134-137`), which left only today: a Perl bug, not a rule. The rows need `history.backend` other than `none`. A flush writes all of a minute's counters in one batched write: the counters are aggregated per vehicle, and each chunk of up to 1000 rows is one read of the current values plus one transaction of per-key DELETEs and one multi-row INSERT, keys in sorted order. The per-day sums are the same as a row-at-a-time write.
- **Notification log.** With `[history] notification_days` above 0 (default 30; hot-reloads), every delivered notification is written as a record of type `*-Log-Notification`: record number from a per-process counter 0 to 65535 that wraps, timestamp the time of the notification, `data` `<letter>,<text>` (`A`, `I` or `E`), the subtype in the `subtype` column (section 33.7), expiry `notification_days` × 86400 seconds after the timestamp (clamped by `max_lifetime_days` like any record; section 26.14). It goes through the `H` queue below, so a full queue drops it and counts it in `records_dropped`; the notification is still delivered. Imported Perl rows of the type are the same records. The rows need `history.backend` other than `none`.
- **`H` write queue.** An `H` record (not acknowledged) goes through one bounded queue of `history.queue_records` (default 8192, read once at startup, not reloadable, section 12) to up to eight concurrent writer tasks; the records of one vehicle keep their arrival order. The writers insert up to 50 rows per transaction, in batches written in sorted key order as one multi-row INSERT after per-key DELETEs. When the queue is full the record is dropped and counted in `records_dropped` (section 7.1). One rate-limited WARN is logged (`governor`, one line per minute plus the count, as in section 13). At shutdown the writers drain the queue for `history.drain_seconds` (default 30, read once at startup, not reloadable, section 12); what is left then is counted in `records_dropped` and logged once as `the history writer did not drain in time; N records lost`.
- **`H` queue byte budget** (security review sec0, SEC0-5). `[history] queue_bytes` (default 64 MiB = 67108864; `0` = no byte limit; read once at startup, not reloadable, section 12) caps the bytes held in the `H` write queue. The bytes of a record are counted when it is queued and released when a writer takes it. A record that would go over the budget is dropped and counted in `records_dropped`, like a record dropped because the queue is full (one rate-limited WARN). The queue is split into shard channels (one per writer, keeping the arrival order of one vehicle); each shard channel holds `queue_records / 8` records, so the total stays `queue_records`. Each vehicle also has a share of the queue: at most `[history] queue_records_per_vehicle` (default 256) records of one vehicle wait in it at once. A record over its vehicle's share is dropped and counted in `records_dropped`, like one dropped for a full queue, so one flooding module cannot fill the queue for the others (section 30, D25). The share is read once at startup, like the queue.
- **Expiry.** An hourly sweep deletes records whose lifetime has passed, in batches of `[history] expiry_batch_rows` rows per statement (default 5000) with a pause of `[history] expiry_batch_pause_ms` (default 100) between batches, so it never holds the writers for long (section 30, D30). Both keys hot-reload. `expiry_batch_rows = 0` deletes unbatched, all expired rows in one statement (section 30, D30). The per-message log keeps its lifetime (`log_records_seconds`, default 86400).
- **History limits** (owner, 2026-12-16; section 25 decision 14). Two keys under `[history]`, both reloadable (section 12):
  - `max_lifetime_days` (default 365). A record's lifetime from the module is clamped to this many days. `0` means no clamp.
  - `max_rows_per_vehicle` (default 1000000). When a vehicle holds more rows than this, its oldest rows are deleted first. This is checked by the periodic history sweep, so the cap is approximate between sweeps. `0` means no cap.
  - The limits apply to MP `H`/`h` records, MQTT aged records, notification records and imported history (section 18) alike.
- **Deletion.** Deleting a user deletes the records of that user's vehicles in the same operation (section 9.1). Deleting a vehicle deletes that vehicle's records the same way.
- **A reused vehicle id** (section 30, D2). `command_audit` rows and history rows of a deleted vehicle can outlive it (the audit keeps its 90 days, and a history delete can fail part-way). Every owner-facing read (`vehicle.commands.list`, `vehicle.command.get`, `vehicle.history.summary`, `vehicle.history.list`, the v1 `/api/historical` routes and the notification list) returns only rows created at or after the `created_at` of the current vehicle row. Admin audit reads keep everything. No migration is needed. The floor also applies to the stored notification read (`vehicle.notifications.list`), the history list and summary and both v1 `historical` queries (section 31, L13). The full `import-perl` run sets an imported vehicle's `created_at` so that the floor never hides imported history (section 18, section 31, N2). A grantee with `read` sees the whole notification history from that floor, as for history, including rows from before the grant (section 31, L20).
- **When history is off.** With `history.backend = "none"`, records are acknowledged and dropped, the message log, the utilisation and the notification log are not written, and reads return empty results. `vehicle.notifications.list` then answers the last 50 notifications held in memory (section 26.14).
- **`/api/historical` (v1)** returns at most 10,000 rows per call. `since` is the only paging key, so more than 10,000 rows in the same second can be skipped.

### 7.6 Persisted vehicle state

Perl kept the last record of each type in `ovms_carmessages` (`DbDBI.pm:453`), and apps, `/api/status` and the rest read it after a restart or while the module slept (`ApiV2.pm:680-698`). This server does the same. (Reversed 2026-12-17: Perl parity, gaps G-PERSIST and G-STATE; section 25 decision 18.)

- **What.** The CoreStore table `vehicle_records` holds one row per (vehicle, record code): the record text, the time it was received (UTC ms), a paranoid flag and the paranoid token. Each vehicle row also holds `ptoken` (the paranoid token, `v_ptoken` in Perl) and `last_update` (the time of the latest record; the source of `T`). The columns are in section 10.
- **Which records.** `S D L F W Y X`, every other code that section 7.1 keeps as `v2.<code>`, and the paranoid `EM` records (section 8.1). Not kept: metrics that no record carries, groups, presence, notifications and commands.
- **Record text.** The text an app would receive at login: the record rendered from the store, in the module's units (section 7.1), at the time of the write. A paranoid record is stored as received, never read. An MQTT uplink is covered the same way, because its records are rendered from its metrics. Perl stored the module's text.
- **When it is written.** Perl wrote each record as it arrived, one SQL statement per message. This server writes behind. A change marks the (vehicle, code) pair dirty. One writer task runs every `metrics.persist_interval_seconds` (default 10, reloadable) and writes all dirty rows in transactions of at most 500 rows, and after a restart about 100 vehicles share one transaction (section 30, E10). When a module uplink drops, that vehicle's dirty rows are written at once. All dirty rows are written at shutdown. The MP module sessions are closed first, by the same close a disconnect takes, so each session's pending records are settled into the dirty set and no module delivers once the flush has run (`shutdown_settle` and `close_module_sessions`, `crates/ovms-server-x/src/server.rs`). The close waits until every module session has ended, for at most `SHUTDOWN_DRAIN` (5 s, the bound the shutdown also uses for in-flight requests); a session that does not end inside it is logged at WARN and left to the abort. A value that arrives after the close is dropped, as it is counted today, and so is a record that is in a module's socket buffer but not yet read when the close lands. The shutdown flush then writes every dirty row (`persist_flush_all`, `stores.rs`) and waits for a periodic flush that is in progress (they share `Shared.persist_lock`), so the vehicles that flush took are written before the stores close and are not lost. A record whose text did not change only refreshes its time, and that is written at most every 5 minutes. A crash loses at most the last 10 s of changes and 5 minutes of time. A write failure is logged at WARN and retried at the next run. The queue is the dirty set, bounded by vehicles × codes.
- **Loading.** At start, before any listener opens, every row is unpacked into the LiveStore with `stale = yes`, `updated` = the row's time and source `store`, and `last_update` goes to the hub. The limits of section 7.1 apply and a refusal is counted. A login or request then shows the last known car, and `T` is the real age. The module's next record replaces it.
- **Units.** The stored `S` text carries its own flag, so the units survive a restart.
- **Retention.** As in Perl, a row is kept until the vehicle is deleted. `metrics.forget_after` does not remove it. A new record replaces its row. Deleting a vehicle or its owner deletes its rows in the same CoreStore transaction. Moving a vehicle to another owner keeps its rows, `ptoken`, `last_update`, `phone` and `disconnected_at` (section 9.1; decision 22). The table is bounded: one row per code per vehicle.
- **Uplink end time.** The vehicle row also holds `disconnected_at` (UTC ms, nullable): when the last module session ended. It is set when an uplink drops and is written with that vehicle's dirty rows at once. At shutdown the module sessions are closed first (above), so every vehicle gets its real disconnect time; only a vehicle whose session the close could not end inside the drain still counts as connected and gets the shutdown time. After a crash the stored value may be older than the real end, so at load the server uses the later of `disconnected_at` and `last_update`. It is loaded with the other state and shown as `Uplink.disconnected_at` (section 8.4). A new module session sets the in-memory value to `null` and the row at the next write. (Section 25 decision 19.)
- **Import.** `import-perl` imports `ovms_carmessages` (section 18), so a car that sleeps through the cut-over still shows its last state.

## 8. Interfaces

### 8.1 MP (protocol v2)

The contract is `docs/api/mp-v2.asyncapi.yaml`. Stage 0 builds it from D §1.2–1.3 and §4.

**Session kinds.** The first line must arrive within 15 s. While the pre-authentication pool of the listener is more than half full, the limit is `[limits] mp_first_line_seconds_busy` (default 5 s), and each refusal is counted and logged once a minute with the counts (section 30, D28). The busy deadline is `min(busy, normal)`: it never lengthens a listener's own wait. It applies to the MP first line, the `/apiv2` first frame, the MQTT CONNECT wait and the HTTP header wait. The WebSocket hello (`ws_hello_seconds`) is not busy-aware.

| First line | Kind | Authentication |
| :-- | :-- | :-- |
| `MP-C 0 <token> <digest> <vehicleid>` | Module | HMAC-MD5 with the vehicle password |
| `MP-A 0 …` | App (Android, iOS) | The same |
| `MP-B 0 …` | Batch client | The same. Receives `Z`, the records and `T`, but no peer count (`ApiV2.pm:700-725`) |
| `MP-A 1 <user> <password-or-key> <vehicleid\|*>` | App (OVMS-X), plaintext lines | Account password (also for an account with TOTP: section 9.2), or an API key with `v2` permission. `*` selects the owner's first vehicle. The reply is `MP-S 1 <user> <vehicle> <all vehicles…>` (D §1.3). Accepted on plaintext transports, as Perl does, unless `v2.allow_password_on_plaintext = false` (default `true`) |
| `GET /apiv2 HTTP/1.1` | MP over WebSocket | The connection is handed, with the bytes already read replayed, to the axum/hyper stack, which performs the RFC 6455 upgrade. On the MP port, an HTTP request that is not a valid `/apiv2` WebSocket upgrade gets one error answer and the connection is closed (no keep-alive). Then `MP-A 1`, one line per frame. Inbound text and binary frames are both accepted (`ApiV2.pm:366`); the server sends text |
| `AP-C …`, `MP-S …`, other | Unsupported | Close, logged at INFO |

**Crypto.**

- The scheme `0x30` handshake must match `ApiV2.pm` byte for byte. It is:
  - server token;
  - server digest;
  - session key;
  - two RC4 streams, each primed by discarding 1024 bytes.
- RC4, Base64 and HMAC-MD5 stay inside `ovms-v2`.
- Digests are compared in constant time.
- The client token must be at least 16 characters. The last 32 client tokens of each vehicle are remembered, and a repeated one within 24 h is refused with a WARN. This defends against replay.
- RC4 and HMAC-MD5 remain the legacy cost of compatibility.

**Module messages.**

| Code | Handling |
| :-- | :-- |
| `S D L F W Y X` | Unpacked into metrics. The field tables are the prototype's `metrics.rs`, plus `m.net.type` in `F` and the sensor-mapping lists in `Y`. `F` carries the signal strength as 0-31; the metric `m.net.sq` is in dBm (`2 × value - 113`), and an `F` that the server writes has 0-31 again, because the apps convert it themselves. A `0` is stored as empty: the module sends it for "not known" and for a signal stronger than -51 dBm (owner, 2026-12-31) |
| `P` | Notification |
| `H` / `h` | History |
| `g` | Group message (`groupid,groupmsg`). Group messages are kept per vehicle and per group (the newest replaces the older). A `G` from any app or batch client replays every vehicle's outstanding message for that id, and an app (not a batch client) is added to the live subscriber set. Each message is sent as `g<vehicleid>,<group>,<msg>`. A vehicle's messages are deleted when its module disconnects. A group id is 1–32 characters of `[A-Za-z0-9_-]`, uppercased; an app may subscribe to at most 16 groups. A message is at most 1 KiB, not empty, and holds no control character (below 0x20, and 0x7F); a message that does is refused and not relayed (section 30, D3). Groups are **global**, as in Perl: a group id is shared across owners, so a group message is public to anyone who knows the group name (section 30, D4) |
| `A` | Answered with `a` |
| `E` | Paranoid mode: stored and relayed unread, as in Perl (below). The server never decrypts. (Reversed 2026-12-17: Perl parity; section 25 decision 18.) |
| `c` | The result of a command. It goes to the app at the head of the command queue. With no command waiting it goes to every app and batch session of the vehicle (section 7.4) |
| Any other code | Stored as `v2.<code>` and relayed, except the server-owned codes `A a C c E f G g H h P p T Z`, which are never stored as `v2.<code>` and never forwarded as raw records |

**Paranoid mode** (rules of `ApiV2.pm:984-1016`). A module in paranoid mode sends `ET<token>` once, then every record as `EM<code><data>`, with `<data>` encrypted by the module under a key the apps know. The server never decrypts and never needs that key. Only a module may send `E`: from an app or batch client it is discarded and logged at DEBUG. (Perl read it from any client type, but only the module's own token is meaningful.)

- **`ET<token>`.** `<token>` is the rest of the line, 2 to 255 characters; any other `ET` or `E` form is logged at WARN and dropped. The server sets it as the session's token, relays `ET<token>` at once to every app and batch session of the vehicle, and, when it differs from the vehicle's stored `ptoken`, stores it there and marks every stored paranoid record that carries another token as invalid (kept, but never replayed or served). The token is not written to a log.
- **`EM<code><data>`.** `<code>` is one character, `<data>` at least one. The record is stored in the slot of `<code>` with the paranoid flag set and the session's token, replacing the plain record of that code. A later plain record of that code replaces it, and clears the flag. The same code rules apply as for a plain record: a server-owned code or a character outside `[A-Za-z0-9]` is dropped and counted in `records_dropped`. The line is relayed as received (`E` + `M<code><data>`) to every app and batch session, then `f<version>` if `<code>` is `F`, then `T0`, as for a plain record. It is never unpacked, so MQTT, HTTP v2 and the web UI show nothing of a paranoid car, and HTTP v1 answers `502` (section 8.3). It is persisted (section 7.6) and `last_update` advances.
- **Replay.** An app or batch session receives the stored paranoid records at login in the slot order of the plain records (section 8.1, app sessions), with `ET<ptoken>` sent once before the first of them.

**App sessions.**

- **On login** the server sends, in this order:
  1. `Z0` or `Z1`;
  2. every record rendered from the store, in the order `F`, `S`, then the other codes ascending (`DbDBI.pm:271`). A stored paranoid record is sent as `EM<code><data>` in the slot of its code, and `ET<ptoken>` once before the first one;
  3. `T<seconds since last update>`, from the persisted `last_update` (section 7.6).

  This is the order in `ApiV2.pm:675-698`, to be confirmed against Android and iOS.
- **While connected**, metric changes are coalesced for 250 ms per vehicle and record code, then rendered.
  - After each batch the server sends `T0`.
  - After a batch that contains `F`, it also sends `f<server version>` (`ApiV2.pm:1239-1241`).
- **Messages from the app:**
  - `A` is answered with `a`; `a` is ignored.
  - `P`, from any client type, is relayed to the vehicle's apps and to push.
  - `C` becomes a command.
  - `p` registers push (both forms).
  - `G` subscribes to a group.
  - Any other code is forwarded to the module, but only when the client is an app (`MP-A`). From a batch client it is discarded (`ApiV2.pm:1243-1247`).

**Module sessions.** A new module login closes the previous module session of that vehicle. The module receives `Z<n>` whenever the app count changes. As Perl does (`ApiV2.pm:481-497`), the first failed `MP-C` digest for a vehicle sends its owner the alert "Vehicle authentication failed", and the next successful login sends "Vehicle authentication successful". Each goes out once per vehicle until a success. A refusal of `MP-C` has two forms (section 30, D26, confirmed by the owner 2026-12-20 (N12)). When a login budget or back-off is in force (the throttle answers "server unavailable", section 9.2), the server sends one plaintext line `MP-S 1 busy` and closes. When the credentials are wrong (unknown vehicle, bad digest), the server closes silently, as Perl does (`ApiV2.pm:460-470`). The module firmware counts a silent close while it authenticates as a wrong password and stops reconnecting for good after three; any other line makes it log "Invalid server message" and retry in 60 s (`ovms_server_v2.cpp:1129-1146`, `:246`, `:349-353`). So a refusal that is only transient must not look like a wrong password, and a wrong password keeps the firmware's three-strike stop. Each text ends with the module's address, as in Perl: `Vehicle authentication failed (<ip>)` and `Vehicle authentication successful (<ip>)`, where `<ip>` is the peer address after PROXY processing, without the port. The alert goes only to the owner. (Reversed 2026-12-17: Perl parity; section 25 decision 18.)

**Limits.**

- Idle timeouts: module 16 min, app 20 min, batch 5 min. The Perl code defaults are 16, 20 and 2 min (`ApiV2.pm:64-66`); the shipped Perl config sets batch to 5 min (D §1.2).
- **TCP keep-alive.** Every plain and TLS TCP socket of the MP and MQTT listeners gets `SO_KEEPALIVE` with idle 240 s, interval 240 s and 9 probes, plus `TCP_NODELAY` (`ApiV2.pm:86-96,122-125`). A dead cellular link is then found in about 40 minutes at worst, before a NAT forgets the flow. (Reversed 2026-12-17: Perl parity; section 25 decision 18.)
- Maximum line: 64 KiB.
- First line: 15 s. On `/apiv2` the 15 s covers the whole pre-upgrade exchange, up to the `101`.
- Write timeout: 30 s.
- The line cap, the first-line time, the WS message cap (1 MiB) and the 16 KiB upgrade-header cap apply to `/apiv2` as to the other MP transports.
- Connection caps are in section 14.
- **Relayed text** (section 30, D3). The plaintext channel encoder refuses to send any payload that contains CR or LF, whatever its source, so no relay path can split a line into forged lines in another user's session. The refusal is logged at WARN, rate limited.
- **Message rate** (section 30, D25). Each MP session has a token bucket of `[limits] messages_per_second` (default 50) and `[limits] bytes_per_second` (default 65536) for the lines it receives. A line the bucket cannot pay for waits: the session is read more slowly until the bucket can pay, and the session stays open (the other sessions are unaffected). A line larger than one second's byte budget is admitted when the bucket is full; the balance floors at 0 (owner, 2026-12-22), so the following lines wait only for the bucket to refill from empty, never for the excess to be paid back. The bucket meters what a client sends; server publishes never wait on it.
- **Connections per account** (section 30, E2). An app login that finds the account already holding `[limits] connections_per_account` (default 32) MP seats is answered with the plaintext line `MP-S 1 busy` and closed; the existing connections stay. A module seat does not count toward the owner's app cap. App logins to `DEMO` have no cap while `democar.enabled` is `true`: all viewers of the demo car share one owner (section 16; owner, 2027-01-01). `mp_connections` still bounds them. MQTT answers the same case with a refusal CONNACK (`server unavailable`), and the WebSocket upgrade with `503` (section 14).
- **Push registration** (section 30, E3). `p` is limited to `[limits] push_registrations_per_minute` (default 10, `0` = no limit, read live) per session per minute; a registration over it is dropped with one rate-limited WARN and the session stays open.
- **Session end** (section 30, E4, E5, E6). A session releases its seat, presence and group state in a drop guard, so a panic leaves nothing stale. Seats are indexed by vehicle. After a broadcast lag the resync sends the latest notifications and presence with the snapshot.

### 8.2 MQTT (protocol v3 convention)

The contract is `docs/api/mqtt-v3.asyncapi.yaml`.

**Broker and connections.**

- `rmqtt` is built with its `retain` feature and serves MQTT 3.1, 3.1.1 and 5 on both MQTT listeners.
- Our code accepts the TCP connection, handles PROXY protocol, terminates TLS (with hot reload), and passes the stream to rmqtt through its per-stream entry point (`rmqtt_net::Dispatcher::new` → `v3::process` / `v5::process`). For `/mqtt`, axum performs the WebSocket upgrade and our code passes the binary-frame byte stream to rmqtt in the same way. Those functions are `pub(crate)` upstream, so the patched rmqtt 0.24.0 and rmqtt-net 0.5.0 are vendored in `third_party/` and used through `[patch.crates-io]` path dependencies. `third_party/rmqtt.patch` holds the diff. An upstream PR is deferred.
- Loopback bridging is not allowed.

**Retained storage.**

- `impl RetainStorage for LiveStoreRetain`, in `ovms-mqtt`, adapts the LiveStore. It is installed with `scx.extends.retain_mut()` before any listener starts, and `enable()` returns `true`.
- `set(topic, retain, expiry)` stores through `LiveStore::set`. It ignores `expiry`, because metric lifetime follows section 7.1. A client's Message Expiry Interval on a retained publish is accepted but has no effect on the store.
- `set` never returns `Err` for a limit. Limits are enforced earlier, in the publish ACL hook.
- `get(filter)` builds `Retain` values on demand. Metric entries come from one shared system `From` and a QoS 0 template with no properties. Other entries are rebuilt from their stored publish. A single `get` returns at most `limits.retained_per_subscribe` (default 5,000) entries, and a WARN is logged when it truncates.
- `count()` reports all entries.
- The listener's `message_expiry_interval` is set high (30 days), so that it does not interfere.

**Authentication is per user.**

- The CONNECT `username` is the account name. The `password` is the account password (also for an account with TOTP: section 9.2), or an API key or legacy token with `mqtt` or `v3` permission. With `[mqtt] allow_password_on_plaintext = false` (default `true`, hot-reloads) an account password on a plaintext MQTT transport (1883, `ws`) is refused as a wrong credential; a key or token, and any password on TLS, still work (section 30, D8). Commanding over MQTT (`client/<cid>/command/<id>`) additionally needs `command` permission, as on REST and MP; without it the server answers `ERROR: forbidden`. Account-password sessions are unaffected.
- JWT access tokens are not accepted.
- Anonymous connections are refused.
- The vehicle password is **not** an MQTT credential.
- A username that differs only in case from the account's canonical name authenticates.
- A session topic (publish topic, subscribe filter, or will topic) whose username segment differs from the canonical name only in ASCII case, or whose vehicle-id segment differs only in ASCII case from one of the principal's own vehicle ids, is treated as the canonical spelling: accepted and rewritten. Stored, applied, and projected data use the canonical tree. Deliveries to the session use the spelling it subscribed with. Any other topic is refused as below; another user's name or vehicle, in any case, is never rewritten into the principal's tree. Reason: the firmware builds its topic prefix and will from config as typed (`ovms_server_v3.cpp:1134-1141`) and stops reconnecting on any CONNACK except `0x03` (`:154-167`), and the legacy ACL used the submitted spelling (`ApiHttpMqapi.pm:167-168`).

**Access control (topic path, under the user only).**

- **Subscribe** is allowed only to filters that start with the literal `ovms/<canonical-username>/`, compared without regard to ASCII case (rewritten as above). In the topic, the name is spelled as section 7.1 says (`+` as `%2B`). Others, including `#` and `$SYS/#`, are refused in SUBACK, and the connection stays up. For every principal, admins included (owner, 2026-12-19: an admin login gets no other user's tree over MQTT; admins see other vehicles through the web UI and the API), a filter whose user level (level 2, the level after `ovms`) is a literal `+` or `#` is refused in SUBACK too, in `access::subscribe` and in `canonicalize`, even if the filter would otherwise start with the principal's tree. This is defence in depth: usernames `+`, `.` and `..` are refused (section 9.1), and a wildcard in the user level must never reach another user's tree (security review sec0, SEC0-1; confirmed by the owner 2026-12-18).
- **Publish** is allowed:
  - under `ovms/<u>/<v>/`, when `<v>` is a vehicle owned by `<u>`;
  - under `ovms/<u>/<x>`, when `<x>` is not an existing vehicle ID anywhere. This leaves room for user-level topics such as Home Assistant discovery.

  Any other publish is rejected by `MessagePublishCheckAcl`:
  - outside the user's tree, the client is disconnected: MQTT 5 DISCONNECT `0x87`. MQTT 3.1 and 3.1.1 have no such code, so the connection is closed;
  - under another user's vehicle, or past a limit, the publish is rejected without disconnecting and logged once per session.
- **Client IDs.**
  - A client ID equal to an existing vehicle ID is accepted only from that vehicle's owner.
  - A client ID that is live under a different user is refused: MQTT 5 CONNACK `0x85`; on 3.1 and 3.1.1, CONNACK `0x02`.
  - The same user taking over its own client ID follows standard MQTT and is logged at WARN.
  - Other client IDs are first-come across users, not namespaced per user.
  - The client ID is reserved in the authenticate hook, so two users that connect at the same moment cannot both pass the check (section 30, E7).

**Module uplink.** A session is vehicle V's module uplink when its CONNECT will topic is `ovms/<u>/V/metric/s/v3/connected` and V belongs to `<u>`. Any other session is an app. An app may still publish `metric/` topics for its own vehicles; they are accepted and do not create an uplink.

**Ingest.** The `MessagePublish` hook is the only path from MQTT into the core. It calls `apply()` with source `mqtt`.

- `metric/…` updates the store whether or not the retain flag is set. Subscribers see it as retained.
- `notify/{info,error,alert}/…` becomes a notification.
- `notify/data/…` becomes history (section 7.5). It uses QoS 2, which rmqtt supports.
- `client/<cid>/active` sets app presence, with the firmware's 120 s refresh.
- `client/<cid>/command/<id>` from an app is audited. When the uplink is MQTT, the module answers it directly. When the uplink is MP, the core turns it into a command and publishes the result on `client/<cid>/response/<id>`.
- `client/<cid>/push` is a server extension that registers push. The payload is `pushtype,pushkeytype,token`. An empty payload, `0` or `-` deletes the registration. The push type is compared without regard to case. A registration of type `mail` is stored **unverified** and sends the same one-use confirmation mail as `vehicle.push.create`, with the same budgets (section 11); nothing is delivered to the address until its link is used (SEC0-2, SEC0-3).
- **Server extension topics** are never retained. `client/ovms-server-x/active`, `client/ovms-server-x/command/<id>` and the `client/<cid>/push` registration use QoS 1. `client/ovms-server-x/request/metric` uses QoS 0.

**Projection.**

- The MQTT adapter subscribes to core changes. It publishes changes whose source is **not** `mqtt` with `forwards` (from the system, retained). The `set` that this triggers stores a value equal to the one already there, and announces nothing.
- Changes with source `mqtt` are never projected again.
- **Dirty set** (section 30, D24). There is no fixed projection queue and no global resync of every metric. An event whose source is not `mqtt` marks its vehicle dirty in O(1); the mark never blocks and never drops, so a burst cannot overflow. A presence or peers change marks the vehicle too, because the `client/ovms-server-x/active` watch depends on it. The projector drains the set and, for each dirty vehicle, publishes the latest stored value of each metric, so a burst between two drains publishes only the latest value per metric. The projector remembers the last value it projected per metric, kept per vehicle (`(user, vehicle)` to path to value, `crates/ovms-mqtt/src/project.rs:10-12`), so the stale sweep of one vehicle reads only that vehicle's paths and not every projected metric (`project.rs:261-281`): an unchanged value is skipped and counted (`projection_skipped_unchanged`), and a metric the store has dropped is cleared with an empty retained publish. Notifications are not metrics and cannot be read back from the store, so each vehicle keeps up to 64 for the projector; a burst over that drops the oldest and counts it (`projection_notes_dropped`). `server.get` reports the counters (section 8.4). `projection_resyncs` stays 0.
- **Handshakes** (section 30, D27). rmqtt `max_handshaking_limit` is set from `[limits] mqtt_connections`. It needs no key.
- **Message rate** (section 30, D25). Each MQTT client has the token bucket of section 8.1 (`messages_per_second`, `bytes_per_second`): a line the bucket cannot pay for waits, a line larger than one second's byte budget is admitted when the bucket is full, the balance floors at 0 (owner, 2026-12-22) so the following lines wait only for the bucket to refill from empty, and the server's own publishes never wait on it. The bucket is removed with the client's seat when the client disconnects, so the map holds only connected clients (app client ids change on every connect; `crates/ovms-mqtt/src/presence.rs:424-430`, called at `:123, :144, :161`).
- The server's own identity is client ID `ovms-server-x`. Its publishes come from a system `From`, not from a session, and bypass the ACL. It receives `client/ovms-server-x/response/<id>` through the publish hook, not through a subscription.

**Limits.** All MQTT limits are in section 14.

### 8.3 HTTP API v1 (legacy)

The contract is `docs/api/http-v1.openapi.yaml`. It covers every route in D §2, including `/api/protocol/<id>`, the `DELETE /api/vehicle/<id>` text, and the `501` routes.

- **Paths.** Every route is served both at `/api/<fn>/…` and at `/api/v1/<fn>/…`.
- **Changes allowed.** New optional members, new routes and bug fixes are allowed. Existing members, status codes and error texts never change.
- **Authentication.**
  - `username` + `password` as query or form parameters. The password may be the account password or a legacy token. API keys (`ovk_…`), JWTs and the vehicle password are refused. **TOTP accounts** (section 30, D7): per-request v1 keeps accepting the account password of an account with TOTP, because a legacy app cannot send a code. `POST /api/token` and the cookie login (`/api/cookie`) refuse the bare account password of such an account with `401 Authentication failed`, the answer of any refused v1 login; a legacy token still gets a cookie. A successful v1 password check is not charged against the login throttle, as on MQTT and MP (section 9.2): it spends no per-address place; only a failure does (section 30, D26). If the TOTP status of the account cannot be read (a store error), v1 treats the account as not enrolled (fail-open); the check only narrows what already authenticated, and v1 gets no new failure mode (section 30, D7). A vehicle that an admin has disabled is refused on v1, as on v2, WS and MP (D23). A v1 password check uses the device credential cache (section 9.2).
  - The `ovmsapisession` cookie. It lasts a fixed `http.v1_session_seconds` (default 300) from the login that set it, and use does not extend it. It is `HttpOnly`, `SameSite=Lax`, `Path=/`, and `Secure` by the same rule as the web cookie (section 9.2). Any credential accepted on v1 may get one; there is no separate `session` permission.
  - The `/api/token` routes.
  - **A call with no cookie** (credentials in the parameters) uses one app peer per (user, vehicle) for `GET /api/vehicle/<id>`, the way Perl's fixed key `http:-` did (`ApiHttpCore.pm:293`). Every later call reuses it and touches it, and it ends after `http.v1_session_seconds` with no call, or at `DELETE /api/vehicle/<id>`. (Perl never expired it; the expiry keeps a polling script from pinning an app peer for ever.) A cookie session has one peer per vehicle. A 10 s sweep (Perl `ApiHttpCore.pm:60,77-112`) drops expired cookie sessions and releases their app peers, sending `Z` to each module as the app count falls. `drop_user` and the insert path release peers as well. The hub's 32 app peers per vehicle can no longer be filled by a script. (Reversed 2026-12-17: Perl parity; section 25 decision 18.)
- **Rate limit.** Per client address, after PROXY or `X-Forwarded-For` processing; `127.0.0.1` is exempt. The exemption is exactly the literal string `127.0.0.1`, as in Perl, so `::1` and `::ffff:127.0.0.1` arriving through a trusted proxy are limited. An address starts with 120 requests, regains 60 a minute up to 240, and is forgotten after 5 idle minutes (the Perl values, `ApiHttp.pm:129-175`). A request over the allowance is answered `429` at once with `Retry-After`; Perl delays it by 20 s first.
- **`GET /api/token`** returns each token masked as `****` followed by its last 4 characters. The full token is shown only once, in the `POST /api/token` response. Tokens are stored as SHA-256 only. This is an owner-approved change from the Perl behaviour. `DELETE /api/token/<token>` echoes the path segment unmasked, since the client just sent it. `DELETE /api/vehicle` keeps the Perl bytes.
- **`POST /api/token`.** `application`, `purpose` and `permit` are read from the query, from an `application/x-www-form-urlencoded` body and from a `multipart/form-data` body, as Perl's `$req->parm` does. The documented `curl -F application=… -F purpose=… -F permit=…` therefore works. The 64 KiB body cap applies. Only text parts without a file name count. The `permit` is stored as given: a word, `*`, or a comma list. For a non-admin, `push` is removed from the effective rights of a token with permit `*` (section 30, F3). A non-admin account may mint any permit text, as Perl allowed. The token's effective permissions stay the intersection with its owner's current rights (section 8.4), so `admin` or `*` on a non-admin's token gives no admin right. A word that section 9.2 does not map is stored and has no effect. (Reversed 2026-12-17: Perl parity; section 25 decision 18.) At or above `[limits] api_keys_per_user` the call answers `409` with the body `Too many API keys. Delete unused keys first.` (section 14; owner, 2026-12-19).
- **Tokens with permit `none`.** A legacy token whose stored permit is empty or exactly `none` is refused with `401 Authentication failed` on every route, as Perl does (`ApiHttpCore.pm:1030`). Any other token authenticates; a route that Perl guards with a right (`session`, `token.admin`, `admin`) needs that right, and every other route needs none.
- **Response text.** These are the Perl texts and codes:
  - `401 Authentication failed`
  - `403 Insufficient rights`
  - `403 Forbidden`
  - `404 Unrecognised API call`
  - `501 Not yet implemented`

  `Access-Control-Allow-Origin: *` is kept.
- **Building bodies.** The status, charge, location, TPMS and protocol bodies are built from records rendered from the store, in the module's units (section 7.1), parsed by position as `ApiHttpCore.pm` does. A vehicle with no stored record of a type leaves that record's fields out, and a vehicle with no record at all answers `{}`, as Perl does (`ApiHttpCore.pm:385-481`). The persisted records (section 7.6) answer after a restart, with `m_msgage_*` the real age. `/api/protocol` returns the stored rows with Perl's columns: `m_msgtime`, `m_paranoid` (the JSON number `0` or `1`), `m_ptoken`, `m_code`, `m_msg`. For a paranoid row `m_msg` is the opaque payload. When the record that a route reads is a paranoid one, the route answers `502 Paranoid vehicles not supported by api`, as Perl does (`ApiHttpCore.pm:407,511,561,611,666`). TPMS for a vehicle that reports no wheel names (MQTT only) uses `fl,fr,rl,rr`. (Reversed 2026-12-17: Perl parity; section 25 decision 18.)
- **Bug fix.** `carawake` and `alarmsounding` are corrected at every occurrence (`ApiHttpCore.pm:467,474,744`).
- **Side effect.** `GET /api/vehicle/<id>` registers an `http-v1` app peer (one per user and vehicle, reused; see Authentication).
- **`GET /api/historical/<id>`** (summary). One row per type with `since` applied to the rows, not to whole types: `totalrecs` = the rows after `since`, `distinctrecs` = the number of distinct record numbers among them, `first` and `last` = the oldest and newest of those rows, and `totalsize` = the sum over those rows of the byte lengths of type, data and vehicle id plus 20 (`DbDBI.pm:324-344`). `distinctrecs` and `totalrecs` are JSON numbers; `totalsize` is a JSON string, as DBI returns a `SUM` (golden corpus). `GET /api/historical/<id>/<type>` sends `h_recordnumber` as a JSON number. (Reversed 2026-12-17: Perl parity; section 25 decision 18.)
- **Not served:** `/mqapi/*` and `/file/*`.
- **Request logs** print the path only, never the query string.

### 8.4 HTTP API v2 (new)

The contracts are `docs/api/http-v2.openapi.yaml` and `docs/api/ws-v2.asyncapi.yaml`.

**REST.**

- **Resources and methods.** Resources live under `/api/v2`. Methods:
  - `GET` reads.
  - `POST` creates. The answer is `201` with `Location`, except that a command is `202 Accepted` with `Location`. A `POST` that is an action and not a creation answers `200` or `204`.
  - `PUT` is used by `me.password.set` (`PUT /api/v2/me/password`) and `vehicle.password.set` (`PUT /api/v2/vehicles/{vehicle_id}/password`).
  - `PATCH` takes `application/merge-patch+json` (RFC 7396).
  - `DELETE` answers `204`.
- **Bodies.** JSON in UTF-8. Times are RFC 3339 UTC.
- **Errors** are `application/problem+json` (RFC 9457): `type`, `title`, `status`, `detail` and `code`.
  - All five members are always present.
  - Validation errors use `code = "validation"`, with `errors: [{pointer, detail}]` (RFC 6901). The pointer addresses the request body (`/text`). A path or query parameter is `/params/<name>`. Both are the same over WebSocket.
  - The OpenAPI file lists every `code`.
- **Lists** return `{"items": […], "next_cursor": "…"}`, with `limit` (1–1000, default 100) and an opaque `cursor`. `users.list` and `admin.vehicles.list` also take `offset` and answer `total` (below).
- **Authentication** is `Authorization: Bearer <JWT or API key>` (RFC 6750), or the web session cookie.
  - A `401` carries `WWW-Authenticate: Bearer`, plus `error="invalid_token"` when a token was presented.
  - A `403` for insufficient permission carries `error="insufficient_scope"`.
  - A token in the query string is never accepted.
- **Rate limits** answer `429` with `Retry-After`.
- **MCP.** `mcp.post` (`POST /api/v2/mcp`) is REST only and takes an API key with `read`. It is the one operation that refuses a JWT and ignores the session cookie. Section 32 has the rules.
- **Interactive-only operations.** `auth.reauth`, `me.update`, `me.delete`, `me.password.set`, `vehicle.password.set`, `me.totp.*` except `get`, `me.passkeys.create`, `me.passkeys.delete`, `me.identities.delete`, `me.keys.create`, `me.keys.delete`, `me.sessions.delete`, `me.sessions.deleteOthers`, `vehicle.grants.create` and `auth.app.authorize` refuse API keys with `403` and code `forbidden`. A leaked key cannot mint keys or change credentials. `me.appdata.get`, `me.appdata.set` and `me.appdata.delete` are interactive-only too, with the same `403` (section 33.9).
- **Recent re-authentication.** `me.password.set`, an email change through `me.update`, `me.totp.setup`, `me.totp.confirm`, `me.passkeys.create`, `me.passkeys.delete`, `me.identities.delete`, `me.keys.create`, `me.delete` and `vehicle.password.set` (ten operations besides `auth.reauth`) also need a credential check made within the last 10 minutes (section 9.2). When it is too old the answer is `403` with code `reauth_required`. The client calls `auth.reauth` and repeats the request.
- **Forced password change.** While `must_change_password` is set, only `me.get`, `me.password.set`, `auth.logout` and `auth.refresh` work. Everything else answers `403` `password_change_required`.
- **Who may call.** Each operation's description says who may call it and which API key permission it needs. The contracts carry no `x-ovms-*` extension for this.
- **CORS.** None by default. `http.cors_origins` enables a fixed list, never `*` together with credentials.
- **Caching.** Responses carry `Cache-Control: no-store`. There are no ETags. The routes outside `/api/v2` of section 26.14 (feeds, sitemap, `robots.txt`, rendered forum pages) set their own `Cache-Control`.

**WebSocket (`GET /api/v2/ws`).**

- **Upgrade.**
  - An RFC 6455 upgrade that requires the subprotocol `ovms.jsonrpc.v1`. Without it the request is refused with `400` and a problem body. The server echoes the subprotocol.
  - An `Authorization` header or session cookie that is present but invalid is refused with `401` before the upgrade. Only a missing credential lets the socket open and wait for `session.hello`. A `session.hello` that still carries no credential is answered with an error and the socket closes `4401`.
  - Text frames only, with no compression.
  - If `Origin` is present, it must equal the origin of `http.public_url` **or** the request's own scheme (taken with `request_scheme`, which honours `X-Forwarded-Proto` from a trusted proxy; section 30, F1) and `Host` (same-origin; device checkpoint 2026-12-17: a browser on `https://localhost:6869` or the LAN address got `403` and the vehicle page showed offline with no metrics). Host names compare case-insensitively. A page on any other origin is refused. A missing `Origin` is allowed. The same rule applies to the `Origin` check on cookie requests that change state (section 9). The web UI shows a banner when the live connection is refused or lost, never a silent offline.
- **Messages are JSON-RPC 2.0.**
  - `id` must be a string of 1–64 characters or an integer. Anything else is `-32600`, answered with id `null`.
  - A duplicate in-flight `id` is `-32600`.
  - `params` must be an object, otherwise `-32602`.
  - Batch arrays are not supported. They are answered with one error object, id `null`, code `-32600`.
  - Notifications (no `id`) never get a reply. Only `subscription.ack`, `subscription.cancel` and `session.ping` may be sent as notifications. Any other method sent without an `id` is not executed and is logged at WARN.
  - The standard error codes are used: `-32700`, `-32600`, `-32601`, `-32602` and `-32603`.
- **Calls.**
  - The method name is the REST `operationId`.
  - The params are the path and query parameters as members, plus `body`.
  - The result is the REST body, or `null` for a `204`.
  - A REST error comes back as `-32000` with `data: {status, problem}`.
  - A fifth concurrent call is `-32000` with `status: 429`.
  - Authentication operations are REST only (`x-websocket: false`).
- **Authentication.** Either the `Authorization` header or the session cookie on the upgrade, or a `token` in `session.hello`. The hello must be the first call and arrive within 10 s. A second hello is `-32600`. A `token` in a hello on a socket that already authenticated is `-32602`.
  - A socket authenticated by JWT or API key is closed with `4401` when the credential expires or is revoked. This is checked at least every 60 s against the in-memory revocation set.
  - `session.reauth {token}` extends a JWT-authenticated socket.
  - A cookie-authenticated socket lives as long as its session.
- **Subscription methods.** These rules are normative here. They also appear in the AsyncAPI file.
  - **`session.hello`** takes `{api_version, client?, token?}` and returns `{api_version, server, boot, limits}`.
  - **`subscription.create`** takes `{method, params, credit?, min_interval_ms?}` and returns `{subscription, version: 1, snapshot}`.
    - The `method` must be marked `x-subscribable`.
    - The snapshot is the operation's full result. Keyed lists such as metrics are never paged: `limit` and `cursor` in `params` are refused with `-32602`. Their size is bounded by the limits in section 7.1.
  - **`subscription.update`** is a notification: `{subscription, version, changes?, meta?}`.
    - `version` increases by exactly 1 per update.
    - Each change is one of:
      - `add {key, row}`
      - `delete {key}`
      - `replace {key, patch | row}`, where `patch` is an RFC 7396 merge patch, used only when it reproduces the new row exactly (JSON value equality) and contains no `null`, and `row` is used otherwise
      - `reset {snapshot}`, which must be the only change in its update
    - Applying the changes in order must give exactly what a fresh snapshot would.
  - **`subscription.ack {subscription, version}`** grants credit cumulatively. The server never has more than `credit` unacknowledged updates outstanding for a subscription (default 4, maximum 64). While it has no credit, changes merge into one later update.
  - **`min_interval_ms`** (default 250, minimum 50) is the least time between two updates of a subscription.
  - **`subscription.cancel`**.
  - **`subscription.end {subscription, reason}`** is a notification, with reason `deleted`, `unavailable`, `limit`, `completed`, `failed` or `expired`.
  - **`move` changes and `subscription.window` paging** are deferred until an admin screen needs them. Until then, admin lists use REST cursor paging.
- **Command monitor.** `vehicle.commands.create` takes `monitor: true` as a call parameter next to `body`. It is the operation's query parameter, not part of the body. The result then includes a document subscription on the command, which ends with `completed`, `failed` or `expired`. Over REST, `monitor` is refused with `400`. On a repeat with the same `client_ref`, `monitor: true` attaches to the existing command (section 33.4).
- **Limits.** `hello.limits` reports the server's effective values, set under `[limits]`. The defaults are below. It also reports the subscription credit, `min_interval_ms`, ping, idle and hello values given above.

  | Limit | Value |
  | :-- | :-- |
  | Concurrent calls | 4 |
  | Subscriptions per connection | 32 |
  | Inbound message | 1 MiB |
  | Outbound message | 4 MiB |
  | Outbound queue | 4 MiB |

  The server stops reading a socket whose outbound queue is over the 4 MiB cap, so the cap is a real bound. The server pings every 20 s. A connection that sends nothing for 60 s is closed.

  The credential re-check runs every `min(60 s, exp)`. It uses the in-memory registry and the session and key caches, never the database. **Access re-check** (section 30, D22): every `[limits] ws_access_recheck_seconds` (default 30) the server runs the access check again for each vehicle-scoped subscription of the connection. A subscription whose caller lost access (a revoked or expired grant, a removed admin flag, a disabled vehicle) ends with `subscription.end` reason `unavailable`, and removing an admin flag sends this notice too.
- **Close codes.**

  | Code | Meaning |
  | :-- | :-- |
  | `1000` | Normal |
  | `1001` | Shutdown or idle |
  | `1002` | Protocol error |
  | `1003` | Binary frame |
  | `1007` | Bad UTF-8 |
  | `1009` | Message too big |
  | `1011` | Internal error |
  | `4401` | Not authenticated, expired or revoked |
  | `4408` | No hello within 10 s |
  | `4429` | Outbound queue over its cap for 30 s |

**Resources.** **S** marks a subscribable operation.

| Area | Operations |
| :-- | :-- |
| Meta | `api.get` (`GET /api/v2`; also reports the host and the MP and MQTT ports that a module connects to, for the web UI's "Connect a module" panel; `map`, the tile URL and attribution of the location map, or `null` when the map is off, section 15; the `mail` flag of its `auth` object, true when `[mail]` is set up, so the web UI can hide the Add email form, decision 22; the captcha flag of its `auth` object, true when `[auth] captcha` is on, so the web UI shows the widget only then, section 9.1; `features`, the array of built feature names, in the order `site`, `forum`, `support`, empty in a default build, section 26.1; and `app`, an optional object of flags for the OVMS-X app, one member per feature of section 33); `server.get` S (admin); `server.reload` (admin, `POST /api/v2/server/reload`) |
| Auth (REST only) | `auth.login`, `auth.refresh`, `auth.logout`, `auth.register` (requires `captcha`, the solved payload, when `[auth] captcha` is `altcha`; section 9.1), `auth.captcha` (`GET /api/v2/auth/captcha`, no credential; section 9.1), `auth.verifyEmail`, `auth.resendVerification`, `auth.passwordReset`, `auth.passwordResetConfirm`, `auth.oidc.start`, `auth.oidc.callback`, `auth.passkey.options`, `auth.passkey.verify`, `auth.reauth` (authenticated), `auth.app.authorize` (cookie session only; `POST /api/v2/auth/app/authorize`) and `auth.app.token` (no credential; `POST /api/v2/auth/app/token`) for the browser sign-in of the app (section 33.3), on `POST /api/v2/auth/{login,refresh,logout,reauth,register,verify-email,resend-verification,password-reset,password-reset/confirm}`, `GET /api/v2/auth/oidc/{provider}`, `GET` and `POST /api/v2/auth/oidc/{provider}/callback` (the `POST` is the same operation, for a `form_post` provider response, section 9.2) and `POST /api/v2/auth/passkey/{options,verify}` |
| Me | `me.get` S (returns the caller's own `moderator` and `support` flags, section 9.1), `me.grants.list` S (`GET /api/v2/me/grants`: the caller's active grants as grantee), `me.update`, `me.password.set` (`PUT`), `me.delete`, `me.totp.{get,setup,confirm,disable}`, `me.passkeys.{list,create,delete}`, `me.identities.{list,delete}`, `me.keys.{list,create,delete}`, `me.sessions.{list,delete,deleteOthers}` (`POST /api/v2/me/sessions/sign-out-others`), `me.appdata.get`, `me.appdata.set` and `me.appdata.delete` (`GET`, `PUT` and `DELETE /api/v2/me/appdata/{key}`: the caller's own app settings, a small document store that the server does not read; sign-in sessions only; the `appdata` flag of the `app` object of `api.get`; section 33.9) |
| Vehicles | `vehicles.list` S (optional `metrics`: up to 16 exact metric names in one comma-separated string, so that each row carries those metrics, section 33.5; `api.get` reports the member `list_metrics` of its `app` object), `vehicles.create` (optional `password`; the answer always includes `vehicle_password` once), `vehicle.get` S (includes `connection`, never `vehicle_password`), `vehicle.update`, `vehicle.delete`, `vehicle.password.reveal`, `vehicle.password.regenerate` (`POST …/password/regenerate`) and `vehicle.password.set` (`PUT …/password`, body `{password}`, answers `204`). Reveal, regenerate and set are allowed for the vehicle's owner or an admin, and are audited (the audit line names who). An API key needs the `vehicle` permission, and for an admin acting on another user's vehicle also `admin`; `vehicle.password.set` needs a recent re-authentication, so it refuses API keys. Regenerate and set close the module's MP and MQTT sessions and share one rate limit. A vehicle other than `DEMO` is never owned by the demo-car owner: `vehicles.create` and `vehicle.update` with that username answer `409` `owner_reserved` (section 16). `vehicles.list` and `vehicle.get` also carry `access`: `owner`, `admin` or `grant`; when `access` is `grant` they also carry `grant: {id, perms, expires_at, owner}`. A grantee's `vehicles.list` includes the granted vehicles |
| Grants and access log (core) | `vehicle.grants.list` S (`GET /api/v2/vehicles/{vehicle_id}/grants`; owner and admin; active grants, and those ended in the last 7 days), `vehicle.grants.create` (`POST …/grants`, body `{grantee, perms, expires_at, note?, ticket_id?}`; owner and admin; sign-in session only), `vehicle.grant.delete` (`DELETE …/grants/{grant_id}`; owner, admin and the grantee), `vehicle.access.list` S (`GET …/access`, `from`, cursor; owner and admin; `append`), `me.grants.list` as in the Me row. Rules: Vehicle access grants, below |
| Forum (feature `forum`; REST only; section 26.3) | `forum.categories.list` (`GET /api/v2/forum/categories`), `forum.threads.list` (`GET …/forum/threads`; `category`, `view`, `sort`, `page`), `forum.threads.create` (`POST …/forum/threads`), `forum.thread.get` (`GET …/forum/threads/{thread_id}`; `page` or `post`), `forum.posts.create` (`POST …/threads/{thread_id}/posts`), `forum.thread.moderate` (`POST …/threads/{thread_id}/moderate`), `forum.thread.follow` (`POST …/threads/{thread_id}/follow`), `forum.thread.unfollow` (`DELETE` the same path), `forum.read.mark` (`POST …/threads/{thread_id}/read`), `forum.post.get`, `forum.post.update` (`PATCH`) and `forum.post.delete` (`DELETE`) (`…/forum/posts/{post_id}`), `forum.post.moderate` (`POST …/posts/{post_id}/moderate`), `forum.post.report` (`POST …/posts/{post_id}/report`), `forum.search` (`GET …/forum/search`, `q`, `page`), `forum.settings.get` and `forum.settings.update` (`GET`, `PATCH …/forum/settings`; they carry `category_mail`, section 26.14), `forum.read.mark_all` (`POST …/forum/read/all`), `forum.following.count` (`GET …/forum/following/count`: `{threads, categories}` for the header, section 26.6), `forum.category.follow` (`POST …/forum/categories/{category_id}/follow`), `forum.category.unfollow` (`DELETE` the same path), `forum.category.seen` (`POST …/forum/categories/{category_id}/seen`), `forum.post.revisions.list` (`GET …/forum/posts/{post_id}/revisions`), the category admin operations `forum.admin.categories.create`, `forum.admin.category.update`, `forum.admin.category.delete` and `forum.admin.categories.reorder` (`…/forum/admin/categories`), the moderation operations `forum.review.next`, `forum.review.mark`, `forum.user.mute`, `forum.user.spam_preview`, `forum.user.spam`, `forum.reports.list`, `forum.report.resolve` and `forum.mod.counts` (section 26.13), and the three feeds `forum.feed.site`, `forum.feed.category` and `forum.feed.thread` (`GET /forum/rss.xml`, `GET /forum/c/{slug}/rss.xml`, `GET /forum/t/{id}/rss.xml`; outside `/api/v2`, RSS, section 26.14), and the avatar route `forum.avatar.get` (`GET <ui_path>avatar/{user_id}`; outside `/api/v2`, an image, section 26.12). Anonymous callers may call `forum.categories.list`, `forum.threads.list`, `forum.thread.get`, `forum.post.get`, `forum.search`, `forum.avatar.get` and the three feeds; every other one needs a sign-in. None is callable over WebSocket and none is subscribable |
| Support (feature `support`; REST only; section 26.5) | `support.tickets.list` (`GET /api/v2/support/tickets`; `status`, `assignee`, `opener`, cursor), `support.tickets.create` (`POST` the same path), `support.ticket.get` (`GET …/tickets/{ticket_id}`), `support.ticket.update` (`PATCH` the same path: `status` `closed`, `assignee`), `support.posts.create` (`POST …/tickets/{ticket_id}/posts`), `support.read.mark` (`POST …/tickets/{ticket_id}/read`), `support.ticket.request_access` (`POST …/tickets/{ticket_id}/request-access`), `support.post.update` (`PATCH`) and `support.post.delete` (`DELETE`) (`…/support/posts/{post_id}`), `support.post.revisions.list` (`GET …/support/posts/{post_id}/revisions`) and `support.engineers.list` (`GET …/support/engineers`: the support engineers, for the assignee control). All need a sign-in. Grants from a ticket use `vehicle.grants.create` with `ticket_id` and `vehicle.grant.delete` |
| Discussion, shared (either feature; REST only; sections 26.4, 26.8) | `discuss.preview` (`POST /api/v2/discuss/preview`: Markdown in, HTML out; sign-in), `files.create` (`POST /files`, multipart; sign-in session) and `files.get` (`GET /files/{attachment_id}/{name}`; anonymous for a public forum attachment). The two `/files` routes are not under `/api/v2` |
| Site (every build; GET only; no credential; outside `/api/v2`; XML and text, section 26.14) | `site.sitemap` (`GET /sitemap.xml`), `site.sitemap.part` (`GET /sitemap-{n}.xml`), `site.robots` (`GET /robots.txt`). They are not callable over WebSocket and not subscribable |
| Module summaries (section 8.6) | `vehicle.summaries.list` (`GET /api/v2/vehicles/{vehicle_id}/summaries`), `vehicle.summaries.upload` (`POST` the same path), `vehicle.summary.get` (`GET …/summaries/{summary_id}`) and `vehicle.summary.delete` (`DELETE` the same path) |
| Live | `vehicle.metrics.list` S (items `{name, value, updated, stale}`, optional `prefix`, or optional `names`: up to 64 exact metric names in one comma-separated string, section 33.5; `source` is shown to admins only), `vehicle.apps.list` S (per app peer: interface, `kind` (`app` or `web`), client name and version when known, `user_agent` for a WebSocket, remote address, `connected_at`, `last_message_at`, and `current` over a WebSocket; newest `connected_at` first; owner and admin; section 7.2), `vehicle.notifications.list` S (with a history backend it reads the `*-Log-Notification` records newest first; `q`, `type`, `limit`, `cursor`; section 26.14) |
| Commands | `vehicle.commands.create` (query parameter `monitor`, WebSocket only; the body is a text, a code or a named command, section 33.8; it takes an optional `client_ref` for a safe retry, section 33.4; `api.get` reports the members `command_ref` and `named_commands` of its `app` object), `vehicle.command.get` S, `vehicle.commands.list` |
| MCP (REST only; section 32) | `mcp.post` (`POST /api/v2/mcp`: one JSON-RPC 2.0 message of the Model Context Protocol; API key with `read`; the action tools need `command` too). Not callable over WebSocket and not subscribable |
| History | `vehicle.history.summary`, `vehicle.history.list` (`type`, `from`, `to`, cursor), `vehicle.metrics.history` (`GET /api/v2/vehicles/{vehicle_id}/metrics/history`: `names`, `from`, `to`, `max_points`; series of `[time, value]` per metric, section 33.6; `api.get` reports the member `metric_history` of its `app` object) |
| Push | `vehicle.push.list` (rows carry `last_used_at` and `last_error`, section 11), `vehicle.push.create` (email: the vehicle's user and admin, the new target is unverified until confirmed, section 11; Expo: the owner only, with a token session or a `push` key, section 33.1), `vehicle.push.resend` (`POST …/push/{push_id}/resend`: sends the confirmation mail again), `push.email.verify` (REST only, no credential: `POST /api/v2/push/email/verify`, body `{token}`, answers `204`), `vehicle.push.delete` (a target of any type; the vehicle's user and admin), `vehicle.notify.send` |
| Admin | `users.list` (returns each user's `moderator` and `support` flags), `users.create` (may include `password_hash`, a `$S$` hash, for an import; may set the flags `moderator` and `support`), `user.get` (returns the flags), `user.update` (may set the flags; only an admin changes them, section 9.1), `user.delete` (full cascade, section 9.1), `admin.vehicles.list`, `admin.push.broadcast.create` (`POST /api/v2/admin/push/broadcast`, body `{type, text}`, answers `202`; section 33.12), `admin.push.broadcast.get` (`GET` the same path: phones that a broadcast would reach, and the progress of the last one; section 33.12), `user.keys.list`, `user.keys.delete`, `user.sessions.list`, `user.sessions.delete` (admin; the revocation of `me.sessions.delete`, section 9.2), `user.totp.reset` (`DELETE /api/v2/users/{username}/totp`: clears a user's TOTP, section 9.2). `users.list` takes `q` (case-insensitive substring over username, email and the ids and names of the user's vehicles) and `admin.vehicles.list` takes `q` (over vehicle id, name, phone, and the owner's username and email); both answer `total`, the number of rows that match `q` and the filters, over all pages and independent of the page. Both are paged on the server (owner, 2026-12-19): `limit` (1–1000, default 100, unchanged), `cursor`, and `offset` (integer, 0 or more) so the UI can jump to page N. `offset` and `cursor` together are `400` `validation`. `users.list` also takes `filter` (`admin`, `disabled`, `no_email`; absent = all), `sort` (`username` default, `email`, `created`, `last_login`) and `order` (`asc` default, `desc`). `admin.vehicles.list` also takes `username` (that user's vehicles), `status` (`online`, `offline`, `disabled`; absent = all), `sort` (`id` default, `name`, `owner`, `last_seen`) and `order`. Sort and filter run on the server, and ties break on username or vehicle id. `me.keys.create` answers `409` `limit_reached` at the API key limit (section 14) |

**Authorization.**

- **Discussion operations** (`forum.*`, `support.*`, `discuss.preview`, `files.*`) take a sign-in session or a JWT, except `support.*`, which take the session cookie only: a bearer JWT gets `403` `forbidden` (section 30, F8); an API key gets `403` `forbidden` on all of them, except the three feeds, which ignore every credential. Only the anonymous reads named in the Forum row work with no credential.
- A user reaches their own vehicles. An admin reaches all vehicles.
- API keys carry permissions from this set: `read`, `command`, `vehicle`, `push`, `admin`, `mqtt`, `v2`. The permissions are independent: `admin` does not imply any other. A key's effective permissions are the intersection of its own permissions and its owner's current rights, so a demoted owner's `admin` key loses `admin` at once. The registry enforces this, not only the HTTP layer (section 30, D5, D6): an operation with no permission mapping refuses every API key (`403` `forbidden`); an admin's key reaches another user's vehicle only with the `admin` permission, whatever its other permissions; and an API key never uses a grant (`grant_user` refuses a key). A test covers every operation in `ops.rs`, so a new operation must be mapped or listed as interactive-only.
- `mcp.post` needs `read`. The action tools it offers need `command` as well (section 32). It does not call the kernel or the stores itself: every tool runs an existing operation with the key's own rights, so the rules above apply to each tool call.
- Every request checks the in-memory disabled and revoked sets. Claims inside a JWT are not enough on their own.
- A user also reaches a vehicle that another user has granted to them, within the grant (below).
- An admin reaches the vehicle of a disabled owner. The registry and the HTTP handlers agree on this.
- **`phone`.** A grantee and a public viewer of `DEMO` (section 16) never get the vehicle's `phone`: `vehicle.get` leaves the member out for them.
- **`vin`.** A public viewer of `DEMO` never gets the vehicle's `vin`. A grantee does (section 33.5).

**Vehicle access grants.** A grant gives another user time-limited access to one vehicle. Grants are core and are in every build.

- **Who grants.** The vehicle's owner or an admin creates a grant with `vehicle.grants.create`. The grantee is named by username and is an existing, enabled user other than the owner. A grantee cannot pass a grant on.
- **Fields.** `perms` is `read` or `read,command`. `expires_at` is required, at least 1 hour and at most the `grant_max_days` key of `[limits]` (default 30 days) after creation. An `expires_at` up to 5 s short of 1 hour is accepted, so a timestamp built as now plus 1 hour is not refused for clock slack. `note` is optional and at most 200 characters. `ticket_id` is optional: the support ticket the grant was made from (section 26.5). It is an integer; a string, even a numeric one, is refused. It must be the caller's own open ticket, linked to this vehicle, and the grantee must be the ticket's assignee. Anything else is `400` `grant_ticket`, with no detail about which check failed.
- **One per person.** A new grant for the same vehicle and grantee revokes the earlier one. A vehicle has at most `grants_per_vehicle` (default 10) active grants. An owner creates at most `grants_per_hour` (default 20) grants an hour.
- **Revoking.** The owner, an admin and the grantee (giving it up) can revoke a grant at any time with `vehicle.grant.delete`. Revoking takes effect on the next request, and the grantee's WebSocket subscriptions on that vehicle end at once with subscription.end reason `unavailable`. Expiry has the same effect within `[limits] ws_access_recheck_seconds` (default 30), through the access re-check of section 30 (D22), which uses the registry. A revocation by the system (a ticket that closes or is reassigned, an owner change, expiry) stores `revoked_by` as NULL. A revocation by a person stores that user. A failure to revoke logs one ERROR line in every case.
- **Sign-in sessions only.** A grant is used by HTTP v2 (REST and WebSocket) and the web UI, and only in a sign-in session (the `ovms_session` cookie or a JWT). An API key never uses a grant. `vehicle.grants.create` with an API key answers `403` `forbidden`. HTTP v1, MP and MQTT ignore grants, because they sign in with the owner's credentials or the vehicle password. MQTT grants are left for the unified app project.
- **Allow-list.** A grantee may call exactly these vehicle-scoped operations on the granted vehicle: `vehicle.get`, `vehicle.metrics.list`, `vehicle.metrics.history`, `vehicle.history.summary`, `vehicle.history.list`, `vehicle.notifications.list`, `vehicle.commands.list` and `vehicle.command.get`. With the `command` permission the grantee may also call `vehicle.commands.create`, shell commands and named commands (section 33.8) included, under the normal command rate limits (section 14). `vehicle.commands.list` and `vehicle.command.get` show the grantee only the commands that grantee sent, and, as for the owner, only rows created at or after the current vehicle row's `created_at` (section 7.5). `vehicle.history.summary`, `vehicle.history.list` and `vehicle.notifications.list` show the grantee the whole history from the same floor, rows from before the grant included (section 31, L13, L20). The grantee may also give the grant up with `vehicle.grant.delete`. Every other vehicle-scoped operation answers `404` to a grantee, as for a vehicle the caller cannot reach. A vehicle operation added later is closed to grantees until it is added to the allow-list.
- **Matrix test.** A test generated from the contract runs every vehicle operation against the owner, an admin, a grantee with `read`, a grantee with `command`, a stranger and the API key of a grantee, and compares each answer with the expected one. A new vehicle operation with no entry fails the test.
- **Registry.** Active grants are held in the registry cache and checked there, never in the database.
- **Lists.** `vehicles.list` and `vehicle.get` carry `access` (`owner`, `admin` or `grant`) and, for `grant`, a `grant` object. `me.grants.list` lists the caller's active grants as grantee. It is for sign-in sessions: an API key gets `403` `forbidden`, as for `vehicle.grants.create`.
- **Mail** (section 30, D21). Creating a grant mails the grantee, if the grantee's address is verified. The mail uses a fixed template: the owner's username, the permission, the end time and a link to the web UI. It carries no vehicle id, no vehicle name and no `note`, because those are chosen by the owner. A grantee gets at most `[limits] grant_mails_per_grantee_day` (default 5) such mails a UTC day; a grant over it is still created and sends no mail. Only a mail that is sent counts. The count is persisted in the store per grantee and UTC day (`grant_mail_days`, section 10), so a restart keeps the cap; rows of past days are removed on write. If the store cannot be read, the mail is sent and one WARN is logged (the cap is a courtesy, not a security bound). A grant that a ticket reassignment moves mails the new assignee under the same cap (section 26.5). Nothing else about grants is mailed.
- **Names.** A grantee name with a space, `'` or a non-ASCII character is written in forms, log subjects and `return_to` paths with the escaping rules of sections 9.1 and 13. A test uses a grantee named `Thomas Eckert`.
- **Problem codes.** `grantee_unknown`, `grantee_invalid` (the owner, the caller or a disabled user), `grant_duration`, `grant_limit` and `grant_ticket` (`ticket_id` does not name an open ticket of the caller that is linked to this vehicle and assigned to the grantee). The statuses are in the contract.
- **Logs.** Grant creation, revocation and expiry are INFO lines, component `core`, subject `<vehicle>/u:<grantee>`.
- **Grantee connections are shown.** A grantee's web UI connection is an app peer like any other (section 7.2). It appears in the owner's Apps tab with its address and user agent (`vehicle.apps.list`, section 25 decision 20), and the access log names the grantee. Nothing is hidden from the owner.

**Access log.** Every access to a vehicle by anyone other than its owner is visible to the owner, in `vehicle_access_log` (section 10), through `vehicle.access.list`.

| Kind (the value of `kind`) | Written when | `detail` |
| :-- | :-- | :-- |
| "grant.created" | A grant is created | Grantee, perms, expiry |
| "grant.revoked" | A grant is revoked | Who revoked it |
| "grant.expired" | A grant passes `expires_at` (written by the sweeper) | none |
| "view" | A non-owner uses a read operation of the allow-list. This includes an admin's read of another user's vehicle, with `actor_kind` `admin`. A grantee's `vehicles.list` with `metrics` counts as a read of `vehicle.metrics.list` (section 33.5) | The operations used (for example `status, metrics, history`) |
| "command" | A non-owner sends a command | The command as typed, redacted as in section 7.4 (a named command, section 33.8: its code and parameters) |
| "admin" | An admin uses `vehicle.password.reveal`, `vehicle.password.set`, `vehicle.password.regenerate` or `vehicle.update` (an owner change included) on another user's vehicle | The operation |

- `actor_kind` is `grant` or `admin`. `actor_name` is kept as text, so a row survives the deletion of its actor.
- **One `view` row per access period.** A read more than 30 minutes after the row's `last_at` starts a new row. `last_at` is coalesced in memory and written at most once a minute, so a live subscription does not write per update.
- **Commands** keep going to `command_audit`. The router also writes one `command` row when the requester is not the owner.
- **Not logged:** the owner's own access, admin list operations (`admin.vehicles.list`, `users.list`), and the public viewing of `DEMO` (section 16).
- **Retention.** 90 days, as for `command_audit`. Rows of a deleted vehicle are deleted with it.

### 8.5 Push hub (remote push)

The owner has confirmed that it is kept, with these rules.

- **Protocol.** The hub/edge protocol is the prototype's `POST /api/v2/push/deliver`, re-specified in `http-v2.openapi.yaml`. The edge sends its API key as a Bearer token (the prototype used Basic). There is no status route: a `queued` result is final.
- **Access.** Only an admin can create a key with `admin` or `push` permission. `push_remote.allowed_users` lists the hub accounts.
- **Limits.** At most 20 targets per delivery and 60 deliveries per minute per key. Mail targets are refused.


### 8.6 Module summaries (owner, 2026-12-20)

The server keeps the newest module summaries of each vehicle, so the owner, admins and grantees can read them later. Support sees a module summary only through the copy that a ticket links, or through a grant (section 30, F9); it has no access of its own.

- **Capture.** Whenever a module answers a `module summary` command, through any path (MP command 7, MQTT `client/<id>/command` and its response, the v1 and v2 HTTP and WebSocket command paths, the shell tab, a support ticket), the server stores the output with the vehicle, and still delivers the answer to the requester as usual. The command text matches when, trimmed and lower-cased, its words are a prefix of `module` (at least `mo`) and a prefix of `summary` (at least `s`), and nothing else (so `module summary`, `mod sum`, `mo s`). Capture happens where the command router completes a command (section 8.4 commands), once per answer. An empty output is not stored.
- **Table.** `vehicle_summaries`: `id`, `vehicle_id` (FK, cascade on vehicle delete), `created_at`, `source` (`mp`, `mqtt`, `upload`), `username` (the requester, or the uploader; nullable), `interface` (the requester's interface, e.g. `http-v2`, `mp`, `ticket`; nullable), `output` (text, up to 65,000 bytes, the command output cap). Index (`vehicle_id`, `id`).
- **Keep.** `limits.module_summaries_per_vehicle` (default 5, 1 to 100) newest per vehicle; inserting one deletes the oldest beyond the limit in the same transaction. A reload applies on the next insert.
- **Upload.** The owner (or an admin) can upload a summary as text (a `.txt` file, or pasted) when the module is offline: source `upload`. Up to 65,000 bytes, UTF-8, control characters except tab, CR and LF refused (400 `validation`). It must look like a summary: the text contains `OVMS MODULE SUMMARY` (case-insensitive) or `Version:`; otherwise 400 `validation` with "This does not look like the output of module summary.".
- **Who reads.** The vehicle's owner, admins, and a grantee with an active grant (read is enough). Others get 404. Each read of one summary by a grantee or an admin who is not the owner writes one access-log row (kind `view`, detail `summary`, section 8.4).
- **Operations.** `vehicle.summaries.list` `GET /api/v2/vehicles/{id}/summaries` -> `{items: [{id, created_at, source, username, interface, bytes, firmware}]}` newest first (`firmware` is the `Version:` line's value when found, else null); `vehicle.summary.get` `GET /api/v2/vehicles/{id}/summaries/{sid}` -> the same plus `output`; `vehicle.summaries.upload` `POST /api/v2/vehicles/{id}/summaries` body `{output}` (owner or admin) -> 201 the summary; `vehicle.summary.delete` `DELETE /api/v2/vehicles/{id}/summaries/{sid}` (owner or admin) -> 204. Origin rule; API keys need `read` for the list and the get, and `vehicle` for upload and delete (section 30, D5).
- **Web UI.** The vehicle page gets a **Summaries** tab (owner, admins, grantees): the list (time, source, who, firmware), and the selected summary shown in a monospace block with Copy and Download (`module-summary-{vehicle}-{time}.txt`). The owner and admins get Upload (file or paste) and Delete.

## 9. Accounts and authentication

### 9.1 Accounts and vehicles

**Usernames** (reversed 2026-12-17: Perl parity, gaps G-USERNAME, G-NAME and G10; section 25 decision 18)

- A username is valid exactly when Drupal 7 accepts it (`user_validate_name` in core `modules/user/user.module`). The Perl server took its user names from Drupal (`AuthDrupal.pm`). The rule:
  - 1 to 60 characters (Drupal's `USERNAME_MAX_LENGTH`);
  - ASCII letters and digits, space, and `@ + _ . ' -`;
  - any non-ASCII character except U+0080 to U+00A0, U+00AD, U+2000 to U+200F, U+2028 to U+202F, U+205F to U+206F, U+FEFF, U+FF01 to U+FF60 and U+FFF9 to U+FFFD;
  - no control character (U+0000 to U+001F);
  - no space at the start or the end, and no two spaces in a row.
  Every other ASCII character (``/ # $ % & ! " ( ) * , : ; < = > ? [ \ ] ^ ` { | } ~``) is refused. The regular expression in the contracts is the ECMAScript form of this rule.
- **Reserved names** (security review sec0, SEC0-1; **confirmed by the owner 2026-12-18**: a narrow parity delta, because Drupal accepts these names). The names `+`, `.` and `..` are refused wherever a username is created: `auth.register`, `users.create`, the OIDC first sign-in (no account is created) and `import-perl` (skipped with `invalid_username`). The answer is `400` `validation` with pointer `/username`. They are refused because `+` is an MQTT wildcard level and `.` and `..` are path steps. Every other name that the rule accepts, one that merely contains `+` or `.` included, stays valid.
- It is unique without regard to case (Unicode lower-casing), stored canonically, and immutable. A name that was imported or created is never checked again.
- **How a name is carried.** The canonical name travels as it is, except where a wire cannot hold a character:
  - MQTT CONNECT username, JSON, HTTP Basic and form bodies: as it is (UTF-8).
  - MQTT topic `ovms/<username>/…`: a space, `@`, `'` and non-ASCII as they are; `+` as `%2B` (section 7.1).
  - REST paths (`/api/v2/users/{username}`): standard percent-encoding of a path segment. A space is `%20`, `@` may be `@` or `%40`, and `+` is a plain plus sign in a path.
  - HTTP v1 `username=` in a query or form: a space is `%20` or `+`, and a literal plus sign must be `%2B`, because `+` means a space there (as in Perl, which used the standard form decoding).
  - MP `MP-A 1 <user> <password> <vehicle>` and `MP-S 1 <user> …` split on spaces. A name with a space cannot log in on `MP-A 1`, as in Perl; it uses `MP-A 0` with the vehicle password, MQTT, HTTP or the web UI.
  - Logs: escaped as section 13 says.
- `import-perl` no longer skips a Drupal-valid name. `invalid_username` stays for a name Drupal itself would refuse (for example an empty name, or one with `/`), and now also for `+`, `.` and `..` (above).

**Vehicles** (reversed 2026-12-17: Perl parity, gap G10)

- Perl and its Drupal form accepted any text of 1 to 32 characters for a vehicle id (`openvehicles.module:99-113`, `ovms_cars.vehicleid varchar(32)`) and the firmware sends it as typed (`ovms_server_v2.cpp:1115`). What could work on every wire fixes the rule. A vehicle id is 1 to 32 characters with:
  - no whitespace (the MP first line is split on spaces, `ApiV2.pm:293`);
  - no `,` (the keyed `p` registration, `g` lines and `MP-S 1` lists are comma or space separated);
  - none of `/`, `+`, `#` (an MQTT topic level), so no id needs topic encoding;
  - no control character;
  - and not the single character `*` (it selects the first vehicle on `MP-A 1`);
  - and not `.` or `..` (a path step; security review sec0, SEC0-1, confirmed by the owner 2026-12-18). `import-perl` skips such an id with `invalid_vehicle_id`.
  Letters of any script, digits, `@ . _ - : ' ! $ % & ( ) = ? ~ ; ^ [ ] { } | \ " < >`, and the rest are allowed.
- **Phone.** A vehicle has an optional `phone`: free text, the module's SIM number, 0 to 32 characters from digits, space and `+ - ( )`. Empty means none. The server stores it and sends nothing to it; there are no SMS features (section 25 decision 18). Only the owner and an admin see it: a grantee and a public viewer never do (section 8.4).
- It is globally unique without regard to ASCII case, as in Perl (`uc()` at login, case-insensitive MySQL lookup), stored canonically, and immutable. The URL form is a standard percent-encoded path segment.
- Registering a vehicle is open to every signed-in user, and `limits.vehicles_per_user` defaults to 0 (no limit), as in Perl (section 7.1).
- Its vehicle password is generated at creation unless `vehicles.create` carries `password`. It is stored encrypted (section 9.2) and replaced by `vehicle.password.regenerate` (random) or `vehicle.password.set` (chosen). A password that a person sets must be 1 to 255 printable ASCII characters (0x21-0x7E, no spaces); otherwise `400` `validation` with pointer `/password`. A password that the server generates is at least 8 characters. A password brought in by `import-perl` is kept as it is, at any length, until it is replaced (section 18). The answer of `vehicles.create` always includes the vehicle password once (`vehicle_password`), whoever the owner is, so the creator can type it into the module.
- **Changing the owner** (`vehicle.update` with `username`, admin only; section 25 decision 22). The vehicle keeps its live metrics and records, its persisted records and state (`ptoken`, `last_update`, `phone`, `disconnected_at`), its history rows and the push registrations of the new owner. The push registrations whose user is not the new owner are deleted in the same transaction: the old owner's phones and mail targets belong to the old owner, not to the car (SEC0-6; **confirmed by the owner 2026-12-18**, it refines decision 22, which kept all push registrations). Every active grant on the vehicle is revoked in the same operation, with one `grant.revoked` access-log row each, because the new owner did not give them (SEC0-6, D1 follow-up). The LiveStore moves the retained state from `ovms/<old>/<v>/` to `ovms/<new>/<v>/` (section 7.1). The module's MP and MQTT sessions are closed, because its MQTT topic prefix and credentials' user change; the module reconnects by itself. App sessions of the old owner for that vehicle are closed. The new owner's `limits.vehicles_per_user` applies. The web UI's Change owner confirmation says: "The module is disconnected and reconnects by itself. The car's data stays."
- An empty password never authenticates on any interface. A user with no password hash can never authenticate with a password on any interface.
- A v1 `ovmsapisession` cookie never authenticates on v2: it lives in a separate store, with a fixed 300 s lifetime and no sliding (section 8.3).
- A login for a vehicle, or by a user, that is disabled is refused.

**Passwords**

- Passwords are hashed with Argon2id (m = 19 MiB, t = 2).
- **Imported hashes.** `users.create` and `ovms-server-x import-perl` (section 18) may bring a stored hash instead of a password. The only accepted format is Drupal 7 `$S$`:
  - Drupal 7 `$S$`: 55 ASCII characters, starting `$S$`, with a count character that gives log2 of 7 to 20 (`drupal_hash_ok` in `ovms-auth`). Drupal 6 MD5, Argon2id and any other format are refused. `import-perl` skips such a hash and reports `hash_unsupported` (section 18); `users.create` answers `400`.
  - Anything else, or both `password` and `password_hash`, answers `400` `validation` with pointer `/password_hash`.
  - The hash is never returned by any operation and never written to a log (section 13). It is stored as given.
- **Replacing a `$S$` hash.** The first successful password check of a `$S$` hash writes an Argon2id hash in its place, on every interface that checks the account password: v2 and the web UI, HTTP v1, MP `MP-A 1` and MQTT. The same applies to the check inside `auth.reauth`, `me.password.set` and `me.update`. HTTP v1 login replaces it too. The write changes only the password hash column, and only when the stored hash still equals the `$S$` value that was checked (compare-and-set). It is never a whole-row write, so a concurrent disable, demotion, email change or password change is never undone. If the write fails or finds the hash changed, the login still succeeds, the failure is logged at WARN, and the next login tries again.
- **Same hashing queue.** The `$S$` check and the Argon2id hash that replaces it run as one job in the password-hashing queue (section 9.2): same semaphore, same waiters, same 5 s wait, same blocking pool as Argon2. A full queue is "server unavailable".
- A password has at least 10 characters and must not equal the username.
- An account with no password hash cannot set its first password through `me.password.set` (`403`). It uses password reset (`auth.passwordReset` proves mailbox control); an account with neither a password nor a verified email gets one from an admin.

**First run**

- The first run creates `admin` with a random password and `must_change_password = true`.
- The password is written once, mode 0600, to `<data_dir>/initial-admin-password`, and is never logged.

**Registration**

- `auth.registration = open|closed`, default `open`.
- `auth.email_verification = required|optional|off`, default `required`. With `off`, a self-registered address is stored unverified and is never used to link an OIDC profile (section 9.2).
- With `auth.email_verification = required`, registration is closed at startup with one WARN when `[mail]` is not configured, and also when `http.public_url` is unset (a verification link cannot be built). The WARN text says registration is closed.
- If `[mail]` is not configured, registration is closed at startup with a WARN.
- Without `http.public_url`, the following are disabled with one startup WARN:
  - password reset;
  - email verification;
  - OIDC;
  - passkeys.

**Registration spam controls.** These are part of registration and are in every build.

- **CAPTCHA.** `[auth] captcha` is `altcha` or `off`, default `altcha`. It is a self-hosted proof-of-work check (ALTCHA): no third party, no cookies, no API key.
- **Challenge.** `auth.captcha` (`GET /api/v2/auth/captcha`, no credential) returns an ALTCHA v2 challenge `{parameters, signature}`. `parameters` holds `algorithm` (`SHA-256`), `nonce`, `salt`, `cost` (`[auth] captcha_cost`, default 1000; the built-in cost before revision 11 was 100), `keyLength` (32), `keyPrefix` (`00`) and `expiresAt` (Unix seconds, 10 minutes ahead). The signature is the hex HMAC-SHA-256 of the parameters as JSON with sorted keys, under a key derived from `[auth] data_key_file`. The solver chains `cost` SHA-256 rounds over salt, nonce and a counter until the key starts with `keyPrefix`: about 256 attempts, about 0.25 s in a browser at cost 1000 (section 30, D20). A change of `captcha_cost` applies to new challenges; a challenge issued before keeps the cost it carries and is checked against it. When `[auth] captcha` is `off`, `auth.captcha` answers `404` `not_found`. `api.get` reports whether the CAPTCHA is on in the captcha flag of its `auth` object (true when on), so the web UI knows whether to show the widget; a server that predates the member omits it. The exact steps and a test vector are in plan/stage-5/logs/altcha-v2-algorithm.md of the Hermes-OVMS folder.
- **Check.** While `[auth] captcha` is `altcha`, `auth.register` requires `captcha`, the base64 of the widget's v2 payload (the challenge and the solution `{counter, derivedKey}`). The server checks the signature, the expiry and the solution, which it re-derives from the counter. A payload is accepted once: used challenges are kept in a bounded in-memory set until they expire. When the set is full, expired entries are evicted first. When it is full of live entries, `auth.register` answers `503` `captcha_busy`. A missing or wrong payload (bad base64 or JSON, wrong signature, expired, wrong solution, or reused) is `400` `captcha_invalid`.
- **Our own code.** The CAPTCHA is written in this project: one HMAC-SHA-256 and a SHA-256 loop. It uses no ALTCHA library (owner, 2026-12-17). The web UI uses the `altcha` widget 3.9.0 (npm, MIT), which speaks the v2 format; the v1 format and `altcha` 1.x are not used.
- **Exemptions.** A first OIDC sign-in that creates an account does not need the CAPTCHA. Registration is web only while the CAPTCHA is on: an app client cannot register through the API. The app registers in the browser instead: it opens the browser sign-in page (section 33.3), where the user registers and verifies the address as on the web, then returns to the app and signs in.
- **StopForumSpam.** `[auth.stopforumspam]` has `enabled` (default `false`), `api_key_file` (needed only for reporting), `min_confidence` (default 50) and `timeout_seconds` (default 5).
- **Lookup.** On `auth.register`, and on an OIDC sign-in that would create an account, the server POSTs the source address, the email and the username to `https://api.stopforumspam.org/api` as form fields (`ip`, `email`, `username`, and `json` for a JSON answer; the API reads query or form parameters, not a JSON body). The answer is read up to 64 KiB. If the address or the email has a `confidence` at or above `min_confidence`, the registration is refused with `403` `registration_refused`, and one INFO line (component `auth`) records the reason. The username alone never refuses.
- **Fail open.** A timeout or an error lets the registration through, with one rate-limited WARN.
- **Report.** "Delete as spammer" (section 26.7) POSTs the username, the registration address, the email and one sample post as evidence (never the moderator's name, section 30, D12) to `https://www.stopforumspam.com/add.php`, with the API key, when the key is configured and the account has a registration address.
- **Terms.** Lookups happen only at registration, never on general traffic, as the StopForumSpam terms require.
- **Registration address.** `users` has `registration_address` (nullable text). `auth.register` and OIDC account creation set it, after trusted-proxy processing. The daily sweeper sets it to `NULL` after 90 days.
- **Email verification** stays required by default, and the new-account limits of section 26.9 apply in the forum.

**Account flags**

- `users` has two booleans, `moderator` and `support`, default `false`. Only an admin changes them, through `users.create` and `user.update`. `user.get` and `users.list` return them, and `me.get` returns the caller's own.
- An admin has every moderator and support power in the forum and support pages (section 26).
- Neither flag gives any vehicle access. A support engineer reaches a customer's vehicle only through a grant (section 8.4).
- Disabling an account or removing a flag takes effect on the next request, because the flags are held in the registry cache.

**Password reset**

- The link is built only from `public_url`.
- The token is 32 bytes, stored as SHA-256, lasts 30 minutes and works once.
- The response is `204` whether or not the account exists, and it is never `429` (section 30, D18): the server sends at most one mail per identifier per `[limits] reset_mail_minutes` (default 10, hot-reloads) and answers `204` for the requests inside that window without a mail. Nobody can use up a victim's allowance.
- **Lookup order** (SEC0-7a). An identifier (`auth.passwordReset`, `auth.resendVerification`, and the login name where an email is accepted) is looked up as a username first, then as an email address. A username that contains `@` can therefore request a reset and a verification mail.
- Reset mail goes only to a verified address of an enabled account. Any other identifier gets the same response and no mail.
- On a successful confirm the email counts as verified.

**Email change**

- `me.update` changes the email only after the new address confirms a link through `auth.verifyEmail`. The request must carry the account's current password, or the session must have re-authenticated within the last 10 minutes (section 9.2). Until confirmation the old address stays.
- `auth.resendVerification` re-sends the verification email, with the same response (`204`, never `429`) for any identifier, and the same one-mail-per-window rule as the reset.
- The sweeper deletes only accounts that were self-registered (`auth.register` or an OIDC first sign-in) while verification was required, are still unverified, have a non-null email, are not admins, do not own a vehicle, and are older than 7 days. The sweeper runs the same removal as `user.delete` (see "Removing an account" below), so caches and live sessions go too. Admin-created, demo and imported accounts are never purged. The 7 days is a new constant.

**Removing an account**

- `user.delete` (an admin, any user) and `me.delete` (the caller, their own account) are one operation. Both answer `204`.
- `me.delete` needs a recent re-authentication (section 9.2). `user.delete` does not.
- When `me.delete` is called with the session cookie, the `204` clears the `ovms_session` cookie, like `me.sessions.delete` of the caller's own session.
- It runs through the registry, as the sweeper does, and does these things in order:
  1. The CoreStore transaction deletes the user, the user's vehicles and their persisted records (section 7.6), API keys, refresh tokens, sessions, passkeys, identities, TOTP, email tokens and push registrations. The last enabled admin is refused with `409` `last_admin`, and nothing changes.
  2. The registry cache drops the user and the vehicles.
  3. The LiveStore purges `ovms/<u>/`, which holds every metric and presence entry of those vehicles (section 7.1).
  4. Every live session of the user and every session attached to those vehicles is closed, on every interface:
     - MP module and app connections;
     - MQTT sessions, including `/mqtt` WebSockets;
     - HTTP v2 WebSockets, with close code `4401`;
     - v1 `ovmsapisession` cookies, which are deleted.
  5. The HistoryStore deletes the `history_records` of those vehicles. A failure is logged at ERROR. The answer is still `204`, and the rows expire at their lifetime.
- **Additions in the same transaction** (grants, and the discussion tables, which exist in every build):
  - Grants the user holds and grants on the user's vehicles are deleted. Access-log rows of the user's vehicles are deleted. Access-log rows where the user is the actor are kept with `actor_name`, so owners still see them.
  - The user's follows and read markers are deleted.
  - Tickets the user opened are deleted with all their posts and attachments.
  - The user's forum posts, and the user's posts in other people's tickets, stay, with `author_id` set to `NULL` and `author_name` set to `deleted user`.
  - Every `discuss_post_revisions` row the user edited stays, with `edited_by` set to `NULL` and `editor_name` set to `deleted user` (owner, 2026-12-22); the revision's "edited by" line then shows `deleted user`.
  - Uploads not used in a post are deleted. A file whose last attachment row goes is deleted from disk (section 26.8).
  - "Delete as spammer" deletes the user's forum posts and threads first (section 26.7).
- Group state is in memory only (section 8.1). It goes when the sessions close. There is no stored group membership.
- `command_audit` is kept for its 90 days (section 10).
- Access tokens of the user stop working at once, because the user is gone from the registry (section 9.2).
- The operation writes one INFO line, `user deleted, by=<admin name or self>, vehicles=<n>, sessions closed=<n>`, with subject `u:<deleted name>` (section 13).

**Admins**

- Admins manage users and vehicles.
- The last enabled admin cannot be removed.
- Disabling a user revokes all of their credentials and closes their live sessions on every interface.

### 9.2 Credentials

| Interface | Credentials |
| :-- | :-- |
| Web UI | Password (+ TOTP), passkey, or OIDC. These give a server-side session cookie: `HttpOnly`, `SameSite=Lax`, with a 30-day sliding expiry. It has `Secure` when `http.public_url` is `https`, or when the request came over TLS (directly, or through a trusted proxy that sent `X-Forwarded-Proto: https`). The cookie is named `ovms_session`. A request that changes state also needs a matching `Origin` |
| HTTP v2 / WS (non-browser) | A JWT access token (EdDSA, 15 min; `iss`, `aud`, `sub`, `exp`, `scope`, plus `sid` and `auth_time`; `sub` is the user id). A token whose user id no longer exists, or whose name now belongs to another id, is `401` with a refresh token (30 days, stored hashed, rotated on use). Reusing a refresh token that has already been rotated revokes that token's whole family and its `sid`, so the family's access tokens stop at once. `auth.logout` with a Bearer token revokes that token's refresh family (`sid`) too. Or an API key |
| HTTP v1 | Account password or legacy token, or the v1 cookie. No API keys. For a TOTP account the bare password works per request but is refused for `POST /api/token` and the cookie login (section 30, D7) |
| MP | `MP-C`, `MP-A 0` and `MP-B` use the vehicle password. `MP-A 1` uses the account password or a key with `v2` permission |
| MQTT | Account password, API key or legacy token |

**Behind a proxy.** `Secure` on the cookie and HSTS follow `X-Forwarded-Proto: https` only from a peer in `[server] trusted_proxies`. This rule is SB-8 (section 25) and section 14, and it is already built. Section 27 relies on it. It adds no new rule.

**Sign-in sessions**

- A sign-in session is one web cookie session (`ovms_session`) or one refresh-token family. The access tokens of a family carry its id in the `sid` claim. A v1 cookie and an API key are not sign-in sessions (an API key is managed with `me.keys.*`).
- A password, passkey or OIDC sign-in creates a session. The server stores, once, when the session is created: the time, the client address (after trusted proxies, section 14) and the `User-Agent` header, cut at 256 octets at a UTF-8 boundary with control characters removed.
- **Cap** (section 30, E1). A user has at most `[limits] sessions_per_user` (default 50) sign-in sessions; creating one more deletes the oldest by `last_used_at`. A cookie session is cached in memory and its `last_used_at` is written at most once a minute. A cached session is read again from the store after one minute, so a changed `auth_time`, a disabled account or an expiry is seen within one minute (E1).
- `me.sessions.list` returns the caller's sessions: `id` (opaque), `kind` (`cookie` or `token`), `created_at`, `last_used_at`, `address`, `user_agent` and `current`. Rows are ordered by `last_used_at`, newest first (ties by `created_at`, newest first). (Section 25 decision 20.)
  - `current` is `true` for the caller's own session: the cookie, or the `sid` of the access token. For an API key no row is current.
  - `last_used_at` of a cookie session is its last request. For a token session it is the last refresh.
- **`last_login_at`.** Every successful sign-in sets `users.last_login_at` to the time of the sign-in: a password, passkey or OIDC sign-in, and a password or API-key check on MP, MQTT or HTTP v1 as far as it signs a user in. A token refresh, a cookie request and an API key call on HTTP v2 do not. The write is batched: the registry keeps the latest time per user and one writer task flushes the dirty set with the writer of section 7.6 (every `metrics.persist_interval_seconds`, at shutdown). A crash loses at most that interval. `User.last_login_at` is `null` until the first sign-in. (Section 25 decision 19.)
- **Admin view of sessions.** `user.sessions.list {username}` returns that user's sessions with the same members as `me.sessions.list`; `current` is always `false`. `user.sessions.delete {username, session_id}` revokes one with the same effects as `me.sessions.delete` (family deleted, `sid` in the revocation set, WebSockets closed `4401`); an id of another user is `404`. Both are admin-only (API key permission `admin`) and each delete writes one INFO audit line (admin, user, session id).
- **Admin TOTP reset.** `user.totp.reset {username}` deletes the user's TOTP secret, any pending secret and the recovery codes, so `totp_enabled` is `false` and the user signs in with the password alone. It is for a lost authenticator and for a TOTP planted by someone else. It leaves sessions alone (list and revoke them as above), answers `204` also when there was no TOTP, is admin-only (API key permission `admin`) and writes one INFO audit line (admin, user). It is one of the admin account operations that need no recent re-authentication, like `user.update` with a password.
- `me.sessions.delete {session_id}` revokes one session of the caller. Any other id is `404`.
  - **Cookie.** The `204` clears the `ovms_session` cookie (`Set-Cookie` with `Max-Age=0`) only when the deleted session is the caller's own cookie session, that is, the session that the request's `ovms_session` cookie names. Deleting any other session, a token session or another cookie session, never sends `Set-Cookie`, and the browser keeps its own cookie. A caller on a token or an API key has no cookie, so the `204` never clears one. (Section 25 decision 20.)
  - The cookie row, or the refresh-token family, is deleted.
  - For a token session the `sid` joins the in-memory revocation set until the longest access token of that session has expired (15 min), so its access tokens stop working at once.
  - Its WebSocket connections close with `4401`.
  - Deleting the current session is allowed and is the same as `auth.logout`.
  - The HTTP v2 push registrations made by that session are deleted with it (section 33.1).
- `me.sessions.deleteOthers` (`POST /api/v2/me/sessions/sign-out-others`, no body) revokes every session of the caller except the current one. It is the "Sign out all other sessions" button of the web UI. (Section 25 decision 21.)
  - Cookie sessions are deleted. Refresh-token families are deleted and their `sid` joins the revocation set, as in `me.sessions.delete`. Their WebSockets close with `4401`. The current session, and its WebSockets, are not touched.
  - It never sends `Set-Cookie`: the caller's own cookie stays. It answers `204`, also when there was no other session.
  - A caller on an API key has no current session, so it is refused with `403` `forbidden` (interactive credentials only, section 8.4). It needs no recent re-authentication, like `me.sessions.delete`: it only ends sessions, and gives an attacker with a stolen session nothing the attacker does not already have. A user who suspects a stolen session should also change the password, which revokes all sessions (section 9.2).
  - It writes one INFO audit line (user, number of sessions revoked), like `me.sessions.delete`.
  - It also deletes the HTTP v2 push registrations of the user that were made by any other sign-in session, an expired one included (section 33.1).
  - **Why POST.** A `DELETE` on `/api/v2/me/sessions` would read as "delete all sessions", the current one included. The contract already uses `POST` on an action path for an operation that is not one resource (`vehicle.password.regenerate`, `auth.logout`), so this one is `POST …/sign-out-others`. The session ids are opaque (`ses_…`), so the literal path cannot clash with `/me/sessions/{session_id}`.
- Admins have no sessions operation for other users. `user.update` with `disabled` and `user.delete` end all sessions (section 9.1).

**Recent re-authentication**

- The access token claim `auth_time` and the cookie session's `auth_time` hold the Unix time, in seconds, of the last interactive credential check: password (with TOTP when enabled), passkey, or OIDC sign-in. A sign-in sets it to the sign-in time.
- `auth.refresh` gives the new access token the `auth_time` of the family. It never advances it. The cookie's sliding expiry never advances it.
- `me.password.set`, an email change, `me.totp.setup`, `me.totp.confirm`, `me.passkeys.create`, `me.passkeys.delete`, `me.identities.delete`, `me.keys.create`, `me.delete` and `vehicle.password.set` need `now - auth_time <= 600 s` (the window). Otherwise the answer is `403` `reauth_required`. A stolen session cannot plant a TOTP secret or a passkey without a fresh credential check.
- An API key has no `auth_time` and can never satisfy this. Those operations already refuse API keys with `403` `forbidden` (section 8.4).
- A session created before this feature has no `auth_time`. It counts as too old until the next `auth.reauth` or sign-in.
- `auth.reauth` is a POST for a signed-in session. The body is the same credential shapes as login: `password` plus `totp` when the account has TOTP, or a passkey assertion (`challenge_id` and `credential` from `auth.passkey.options`). It sets `auth_time` to now on the caller's session, answers `200`, and for a token session returns a new access token carrying the new `auth_time`. The refresh token is not changed: the family's `auth_time` is updated, so the next refresh keeps it. A WebSocket hands the new access token to the server with `session.reauth`. A cookie-authenticated WebSocket sees the new `auth_time` at once after `auth.reauth` on the same session: re-authentication refreshes any cached copy immediately, so there is no delay up to the periodic session check.
- An OIDC-only account (no password, no passkey) cannot call `auth.reauth`. It signs in again through OIDC, which sets `auth_time`.
- A wrong credential in `auth.reauth` is an authentication failure like one in `auth.login`: the same codes (`invalid_credentials`, `totp_required`, `totp_invalid`, `totp_replayed`, `passkey_invalid`), one WARN line with the peer (section 13), a count against the login throttle key and the per-IP login limit (below), and `429` when throttled. A passkey assertion must belong to the caller (same user id). One of another account is `401` `passkey_invalid` and `auth_time` is unchanged. The web re-authentication prompt offers the passkey when the account has one (a passkey-only account has no other way).
- `me.password.set` and an email change through `me.update` already take `current_password` in the request. A correct inline `current_password` is accepted as an alternative proof, so existing clients keep working. Without it, and with a session that is too old, the answer is `403` `reauth_required`. The owner confirmed on 2026-12-16 that the inline alternative stays (section 25).
- An inline `current_password` counts against the same login throttle as `auth.login`, for that account and source address. A throttled account answers `429`, even for the right password. An account with TOTP must also send a valid `totp` code with the inline password; otherwise the answer is `401` `totp_required` (a wrong code is `401` `totp_invalid`, and a right code already used in its step is `401` `totp_replayed`). A wrong inline password gets `401` `invalid_credentials` and one WARN with the peer.

**API keys.** There is one table. A modern key is `ovk_<id>_<secret>`, with the secret stored as SHA-256. A legacy v1 token has `format = legacy`; its value is stored as SHA-256 only. Legacy `permit` words map to permissions once:

| Legacy permit | Permissions |
| :-- | :-- |
| `*` | all |
| `v2` | `v2` |
| `v3`, `mqtt` | `mqtt` |
| `token.admin`, `admin` | `admin` |
| `auth` | `read` |

**Secrets at rest.**

- Vehicle passwords and TOTP secrets are encrypted with XChaCha20-Poly1305.
- The key is in `[auth] data_key_file`, which is generated at first run in `data_dir` with mode 0600.
- If the key file is missing while the store holds sealed rows (vehicle passwords, TOTP secrets), the server refuses to start with one ERROR that names the file. A new key is generated only for an empty store.

**TOTP**

- RFC 6238: SHA-1, 6 digits, 30 s step, accepted one step either side, never accepted twice.
- **Wrong and replayed codes differ.** A code that does not match is `401` `totp_invalid`. A code that matches but was already used in its time step is `401` `totp_replayed`, message "This code was just used. Wait for the next code." The web UI shows that text. Both count against the TOTP rate limit (section 14). They apply wherever a TOTP code is checked: `auth.login`, `auth.reauth`, an inline `totp` with `current_password`, `me.totp.confirm` and `me.totp.disable`. A recovery code that was already used is `totp_invalid`, as it is wrong. (Section 25 decision 19.)
- 8 recovery codes. A new recovery code has 80 bits and is stored as an HMAC-SHA-256 under a key derived from `[auth] data_key_file`; codes stored before revision 11 (40 bits, SHA-256) keep verifying until the user generates new ones (section 30, D17).
- **Lock** (section 30, D17). After `[limits] totp_failures_per_day` wrong codes (default 20) in 24 hours for one account, TOTP logins of the account are locked for 1 hour and the owner gets one mail. A locked login answers `429` `rate_limited` with `Retry-After`. `[limits] totp_failures_per_day = 0` means no lock: wrong codes are still refused and never lock the account.
- **What TOTP covers** (section 30, D7). It protects the web account and HTTP v2 (login, re-authentication and the operations that check a code). It does not protect legacy app logins: MQTT, `MP-A 1` and per-request HTTP v1 keep accepting the account password of an account with TOTP, because those apps cannot send a code. Only v1 `POST /api/token` and the v1 cookie login refuse the bare password of a TOTP account, so a long-lived legacy token is not minted with a password alone. A user who wants no password on a legacy app uses an API key with `mqtt` or `v2` permission. The TOTP setup screen says this.

**Passkeys.** `webauthn-rs`, with discoverable credentials. A passkey can be the only credential an account has. A passkey or OIDC sign-in does not require the TOTP step, because the second factor is the ceremony itself, and the login password throttle does not apply to passwordless sign-ins, which have their own gates.

**OIDC**

- Providers are configured in `[[auth.oidc]]` (`name`, `issuer`, `client_id`, and either `client_secret_file` or, for Apple, `team_id`, `key_id`, `key_file`).
- **Apple client secret.** Apple takes no static secret. With `team_id`, `key_id` and `key_file` (the `.p8` private key) set, the server signs the client secret as an ES256 JWT: header `kid` = `key_id`; payload `iss` = `team_id`, `sub` = `client_id`, `aud` = `https://appleid.apple.com`, `iat` and `exp`, with `exp` at most 180 days after `iat`. The key file is parsed once per config load, so a hot reload (section 12) parses it again. The signed JWT is cached until 24 hours before its `exp`, then signed again; its lifetime is never extended. A provider that sets `client_secret_file` together with any of the three Apple keys, or sets only some of the three, is refused when the config is loaded.
- **Apple identity.** Apple publishes no userinfo endpoint, so `sub`, `email` and `email_verified` are read from the validated ID token; there is no userinfo fallback. The sign-in callback also accepts `POST` with an `application/x-www-form-urlencoded` body (Apple's `form_post` response), with the same parameters as the `GET`; another body type is answered `415`. In Apple mode the authorize URL carries `response_mode=form_post`, which Apple requires when the `email` scope is requested; Apple's page then POSTs the code to the callback. Other providers get no `response_mode`.
- Sign-in uses the authorization code flow with PKCE, `state` bound to a cookie, and a `nonce`.
- **State cookie.** `HttpOnly`, `Path=/`, 10 minutes. `SameSite=None; Secure` when the request counts as secure: a TLS listener, an `https` `public_url`, or `X-Forwarded-Proto: https` from a trusted proxy (section 14). `SameSite=Lax` without `Secure` on plain HTTP. `Lax` is not enough for Apple, whose cross-site form POST would arrive without the cookie, so Apple sign-in needs a secure request. The callback clears the cookie, with the same attributes, on success and on failure.
- `return_to` must be a relative path that starts with `/` and not `//`. The web UI's sign-in page applies the same rule to a `return_to` query parameter and returns there after sign-in (section 26.3).
- A first sign-in creates an account when registration is open. **Username.** The lower-cased local part of the verified email, every character outside `A-Z a-z 0-9 . _ -` replaced by `-`, cut to the 60-character cap of section 9.1. A name already taken (or the demo owner's) gets the suffix `-2`, `-3`, … `-10`, and the base is cut so the suffixed name stays within 60; after ten attempts the answer is `503`. When the local part sanitizes below three characters, the base is `<provider>-<subject>`, sanitized and cut the same way. The username is public, so it shows the local part of the address (for Apple's private relay, a random one).
- **Failure.** A failed callback answers `302` to `return_to`, with `oidc_error=<problem code>` added (`?`, or `&` when `return_to` has a query) and the state cookie cleared; no session is set. The code is that of the failure: `oidc_failed`, `email_not_verified`, `registration_closed`, `registration_refused`, `not_found` or `unavailable`. `return_to` is the one of the ceremony only once the profile has resolved; a failure before that (state, code exchange, token verification, a provider `error`) lands on `/`, because the ceremony and its `return_to` are spent. Both are relative to `[http] ui_path`. A request without `provider` or `state` is no sign-in and keeps the problem document, as does the `415` above. The web UI shows a sentence for `oidc_failed`, `email_not_verified` and `registration_closed`, any other code gets the generic one, and it removes the parameter from the address (section 26.3).
- **Token endpoint refusal.** A non-2xx answer from the provider's token endpoint is logged at WARN (component `auth`) with the status and the response body, control characters escaped and cut to 512 characters. The request form (code, verifier, client secret) is never logged. The user always reads the neutral `oidc_failed` message, never the provider's text.
- **Sign-in buttons.** The sign-in page shows one button per configured provider. One provider fills the row; two or more sit side by side at equal width (owner, 2026-12-22).
- An email address is trusted only if the provider marks it verified. In the ID token an `email_verified` claim of the JSON `true` or of the exact string `"true"` (the form Apple signs) marks it verified; every other value, `"false"`, `"TRUE"` and a missing claim included, leaves it unverified. The userinfo answer keeps the JSON `true` as its only mark. A verified profile links to an existing account only when that account's own address is verified; an unverified or disabled match is refused, and nothing is linked or created. An address counts as verified only when a verification mail proved it or an admin set it. With `auth.email_verification = off`, a self-registered address is not proven, so there is no linking by email.
- An account may link several identities. Only the subject identifier is stored.

**Throttling and overload.**

- **Throttle key.** The failed-login throttle is keyed by (account, source address) only, for every interface (MP module, `MP-A 1`, MQTT, HTTP v1, HTTP v2): 5 failures a minute, then exponential back-off (1, 2, … up to 15 min). The failure streak resets after `[limits] login_streak_reset_minutes` (default 15) with no failure (section 30, D26). A successful v1 password check spends no per-address place; only a failure does. The account in the key is the lower-cased canonical name (at most 64 characters), or the canonical vehicle id, never the typed spelling. The source address is IPv4 /32 or IPv6 /64, and the embedded IPv4 for an IPv4-mapped address. There is no account-wide block, so an attacker cannot lock an owner out from other addresses. The per-source budget stays at 5 failures a minute per (account, source) and 10 failures a minute per source address (`login_per_minute`). Banning a source address is the job of fail2ban (section 13).
- **Disabled account.** A disabled account answers exactly like a wrong password (`401`, the same body) unless the password is right. Only then the answer is `403` `account_disabled`.
- **Device logins.** A device login (MP or MQTT) is never refused as "bad credentials" because of a throttle or overload. It gets "server unavailable": MQTT `0x03` (v3) or `0x88` (v5), MP the line `MP-S 1 busy` and then a close (section 8.1; D26, confirmed by the owner 2026-12-20 (N12)), HTTP `503`. This matters because firmware stops reconnecting for good after an authentication error (D §3). A device login counts only its failures against the per-IP login limit (10 /min); its successes do not. Device logins (MP-C and MQTT module logins) also have their own per-address bucket, `[limits] device_login_per_minute` (default 60), separate from the interactive bucket, so people behind one address cannot lock out the modules behind it (section 30, D26). A successful v1 password check is not charged. A refused `MP-C` login answers as section 8.1 says.
- **JWT revocation.** A logout adds the presented access token to a revocation set. A password change sets the **session floor** of the user to now and persists it (`users.session_floor`, both engines, so a restart keeps it), which revokes the access tokens of every refresh family that were issued before it (by `iat`); a JWT caller of `me.password.set` gets a fresh token pair in the answer (section 30, D16). A password change and a password reset also delete the user's HTTP v2 push registrations that have a session (section 33.1). A password change, a password reset and revoking all sessions of the account (logout everywhere) also revoke the account's v1 tokens and v1 sessions, as they do its v2 sessions. Disabling a user or revoking a session or key takes effect at once. Otherwise an access token is valid until `exp` (15 min).
- **Hashing queue.** Password hashing runs behind a semaphore (default: the number of cores minus 1, minimum 1; `[limits] hash_permits` of 0 or unset means this default; section 30, D27) with up to 1024 waiters (`limits.hash_waiters`), each waiting at most 5 s. A waiter beyond permits × wait ÷ verify time can never be served in time (4 × 5 s ÷ 20 ms = 1000), hence 1024. When the queue is full, the answer is "server unavailable". Argon2 working memory is allocated once per hashing permit and reused, so memory does not grow by 19 MiB per hash. The Drupal `$S$` check uses the same queue (section 9.1).
- **Credential cache.** A successful device credential check is cached in memory for 10 minutes, keyed by the user and a salted SHA-256 of the password. Mass reconnects after a restart then skip Argon2. Concurrent device logins with the same user and password share one check: only the first takes a hashing permit. **Cheap credentials first** (section 30, D27): the vehicle password, an API key and a cache hit are checked before any wait for a hashing permit, so an app login that waits for Argon2 never holds up a module connect. HTTP v1 uses the same credential cache.

## 10. Storage

**CoreStore** (`core_db.backend = sqlite|mysql`)

- Tables:
  - `users`
  - `user_identities`
  - `user_passkeys`
  - `user_totp`
  - `sessions`
  - `refresh_tokens`
  - `api_keys`
  - `vehicles`
  - `push_registrations`
  - `command_audit`
  - `email_tokens`
  - `vehicle_grants`
  - `vehicle_access_log`
  - `discuss_categories`, `discuss_threads`, `discuss_posts`, `discuss_follows`, `discuss_reads`, `discuss_attachments`, `discuss_reports` and `discuss_user_settings` (section 26.2)
- The first migration is the normative column list. It is written in stage 1 and listed in `docs/api/http-v2.openapi.yaml` components where relevant.
- MySQL connections use TLS (`ssl-mode` `Required` by default; a stronger mode in the URL is honoured). SQLite files are created with mode 0600 in a `data_dir` of mode 0700.
- History `data` is limited to 65,535 bytes on both engines.
- `command_audit` carries a nullable `command_id` (UUID), because a command's UUID must survive the 90-day audit.
- `users.email` is unique without regard to case (owner decision 2026-12-14, section 24). Every address is stored lower-cased before it is written, and a unique index covers the stored value. Migration 0002 lower-cases existing rows and adds the index on both engines. `NULL` means "no address"; many rows may hold it. No WebAuthn user handle is stored yet; it is decided in stage 3.
- **Stage 4 migration (0007, both engines).** `sessions` and `refresh_tokens` gain `auth_time` (integer, nullable; null means too old), `client_address` (text) and `user_agent` (text). A refresh token row copies all three from the row it replaces. `refresh_tokens` also gains `last_used_at` (the last rotation of the family). No other table changes. The migration may be renumbered when it is written.
- **Perl parity migration (0008, both engines; may be renumbered).** New table `vehicle_records` (`vehicle_id` references `vehicles` with delete cascade; `code` one character; `msg` text up to 65,535 bytes; `msg_time` UTC ms; `paranoid` 0 or 1; `ptoken` up to 255 characters; primary key (`vehicle_id`, `code`)). `vehicles` gains `ptoken` (text, default empty), `last_update` (UTC ms, nullable) and `phone` (text, default empty, at most 32 characters). Section 7.6 says what goes in them. (Reversed 2026-12-17: Perl parity.)
- **UI data migration (both engines; may be renumbered).** `vehicles` gains `disconnected_at` (UTC ms, nullable). `push_registrations` gains `last_used_at` (UTC ms, nullable) and `last_error` (text, up to 200 characters, nullable). `users.last_login_at` (UTC ms, nullable) is added when the table does not have it. No other table changes. (Section 25 decision 19.)
- **History migration 1002 (both engines).** It adds the nullable text column `history_records.subtype` (section 33.7).
- **History de-duplication migration (both engines; not built yet; it takes the next free history number, because 1002 is the subtype column).** It deletes duplicate rows of (`vehicle_key`, `record_type`, `record_number`, `timestamp`), keeping the newest `id`, rounds `timestamp` down to whole seconds, and adds a unique index on those four columns. History writes upsert on it (section 7.5). Section 18 no longer needs the importer's look-up before each insert, but it stays harmless.
- **Stage 5 migration (both engines; may be renumbered).** It creates every table of the support, forum and grant rules in every build, so a feature build needs no later migration step. A feature controls code, routes, templates and config only.
  - `users` gains `moderator` (boolean, default false), `support` (boolean, default false) and `registration_address` (nullable text). There is no `legacy_name` and no username mapping (section 25 decision 18).
  - `vehicle_grants`: `id` (UUID version 7), `vehicle_key` (canonical vehicle id), `grantee_id`, `perms` (`read` or `read,command`), `created_by`, `created_at`, `expires_at` (required), `revoked_at`, `revoked_by`, `ticket_id` (nullable), `note` (at most 200 characters).
  - `vehicle_access_log`: `id`, `vehicle_key`, `actor_id` (nullable), `actor_name` (text), `actor_kind` (`grant` or `admin`), `grant_id` (nullable), `kind`, `started_at`, `last_at`, `detail`, `command_id` (nullable).
  - The `discuss_*` columns are listed in section 26.2. `discuss_posts` has `reviewed_by` and `reviewed_at` (both nullable) and an index on (`thread_id`, `id`).
  - Attachment files are not in the database. They live under `<server.data_dir>/files`, which must be backed up with the database (section 26.8).
- **Stage 6 migrations (core, both engines).** Migration 0016: `discuss_post_revisions` (`id`, `post_id`, `body`, `edited_by`, `editor_name`, `edited_at`; index on `post_id`, `id`) and `deleted_at`, `deleted_by` on `discuss_posts` and `discuss_threads` (section 26.14). Migration 0017: `discuss_follows.seen_at`; `category_mail`, `digest_sent_at`, `category_mail_day` and `category_mail_count` on `discuss_user_settings`; and `discuss_category_queue` (section 26.14).
- **Stage 7 migration (both engines; may be renumbered).** `users` gains `session_floor` (UTC ms, default 0; section 9.2, D16). Recovery codes keep their column and hold the HMAC form for new codes (D17).
- **Core migration 0024 (both engines).** `vehicles` gains the nullable columns `appearance_model`, `appearance_paint` and `appearance_wheels` (section 33.14).
- **Core migration 0022 (both engines).** `push_registrations` gains the nullable column `reminded_at` (UTC ms; section 33.13).
- **Core migration 0021 (both engines).** `push_registrations` gains the nullable columns `sid`, `api_key_id`, `types`, `name` and `via` (section 33.1).
- **App settings migration (core, both engines).** Migration 0023: `user_appdata` (`user_id` references `users` with delete cascade, `key`, `version`, `data`, `updated_at`; primary key (`user_id`, `key`)), the store of section 33.9. Migrations 0021 and 0022 belong to other items of section 33.
- **Stage 8 migrations (core, both engines).** Migration 0019: `grant_mail_days` (`grantee_id` references `users` with delete cascade, `day` the UTC day number (UTC ms / 86,400,000), `sent`; primary key (`grantee_id`, `day`)), the persisted grant-mail count of section 8.4. Migration 0020: `discuss_posts.purged_at` (UTC ms, nullable), set when the content purge of section 26.14 has emptied the post.
- SQLite runs in WAL mode. MySQL must be 8.0+ or MariaDB 10.6+, with `utf8mb4` and InnoDB.

**HistoryStore** (`history.backend = none|sqlite|mysql`). One table, `history_records`, indexed on (vehicle, type, timestamp).

**Migrations**

- `sqlx` migrations, one directory per engine, run at startup.
- Both engines pass one shared storage test suite.
- SQL uses the subset the two engines share, and engine-specific dialect stays in the engine module.
- Protocol code never writes SQL.

**Retention**

- The audit keeps 90 days. Owner-facing reads of the audit and of history, notifications included, apply the vehicle's `created_at` floor (section 7.5, section 31, L13).
- Unused phone registrations are reminded and removed by the hourly retention sweep (section 33.13).
- Expired tokens are swept daily. The history expiry sweep runs hourly, in batches (section 7.5).
- Persisted vehicle records (section 7.6) are kept until the vehicle is deleted.
- `vehicle_access_log` keeps 90 days, like `command_audit`. Rows of a deleted vehicle are deleted with it.
- The daily sweeper sets `registration_address` to `NULL` after 90 days (section 9.1).

## 11. Push notifications

- **Channels:** APNS (HTTP/2, ES256), FCM (HTTP v1), Expo and mail. The payload builders and failure classification are reused from the prototype.
- **Registrations** come from MP `p`, MQTT `client/<cid>/push` and HTTP v2 (email, and Expo from an app, section 33.1). The push type is compared without regard to case. A registration of type `mail` made over MP or MQTT is stored **unverified**, sends the same one-use confirmation mail as `vehicle.push.create` (same token, same budgets) and delivers nothing until the link is used; the registration itself is accepted, as in Perl (security review sec0, SEC0-2).
- **Permanent failures** delete the registration. An unknown push type is not a failure: a registration whose type is not `apns`, `fcm`, `gcm`, `expo` or `mail` is skipped with one INFO line and kept, as Perl did (`Push.pm:99-104`), so a newer app's registration survives. (Reversed 2026-12-17: Perl parity; section 25 decision 18.)
- **FCM `time`.** The FCM data message carries `type`, `time`, `title` (the vehicle id) and `message`. `time` is the moment the notification was made, as `yyyy-MM-dd HH:mm:ss` in UTC. Android parses exactly that format and uses it to drop duplicates (`MyFirebaseMessagingService.kt:43-72`; Perl `PushGCM.pm:174-185`, `Core.pm:124-130`). The collapse key is the hex SHA-256 of the type, `time`, vehicle id and message, as in Perl. (Reversed 2026-12-17: Perl parity; section 25 decision 18.)
- **Last use.** Each registration has `last_used_at` (time of the last delivery attempt, success or failure) and `last_error` (a short reason class of the last failure, at most 200 characters, never a token or a response body; `null` after a success or before any attempt). A delivery attempt marks the registration dirty. The writer of section 7.6 writes the dirty rows every `metrics.persist_interval_seconds` and at shutdown, so a crash loses at most that interval. Both are shown in `vehicle.push.list`. The user adds an email target (`vehicle.push.create`) and deletes any target of their vehicle (`vehicle.push.delete`), whatever its type; an admin may do both for any vehicle. (Section 25 decision 19.)
- **Email targets are verified before use.** (Section 25 decision 21.) `vehicle.push.create` makes the target with `verified: false` and sends one confirmation mail to the address. No notification, test message or other mail is delivered to an unverified target; delivery skips it silently.
  - The mail says who added the target (the username), for which vehicle (id and name), and that ignoring the mail means nothing will be sent. It carries a link, `http.public_url` plus `/verify-target?token=…`.
  - The token is 32 random bytes, stored as SHA-256 (in `email_tokens`, with the purpose `push_target` and the target id), valid 24 hours and usable once. `push.email.verify {token}` (REST only, no credential) marks the target verified. A bad, used or expired token is `400` `link_token_invalid`. The web page `/verify-target` calls it.
  - If the address equals the verified email of the vehicle's user (compared lower-cased), the target is verified at once and no mail is sent, whoever adds it.
  - `vehicle.push.resend` (the vehicle's user or an admin) sends a new confirmation mail and invalidates the earlier token. It is limited to 3 per hour per (vehicle, address) pair, not per row id, so deleting and re-adding the target does not reset the gate (`429` `rate_limited`). On a target that is already verified it answers `204` and sends nothing; on one that is not an email target, `404`.
  - An unverified target older than 7 days is deleted by the sweeper that purges unverified accounts (section 9.1). Deleting a target deletes its token.
  - Without `[mail]` or `http.public_url`, `vehicle.push.create` answers `404` `feature_disabled` as before.
  - **Per-user limit** (SEC0-3). A user may cause at most `[limits] push_confirm_per_hour` confirmation mails an hour (default 10; `0` = no limit), counted over `vehicle.push.create`, `vehicle.push.resend` and the MP and MQTT registration together. Over the limit the target is still stored, unverified, and no mail is sent. REST answers `429` `rate_limited` with `Retry-After`; MP and MQTT keep the registration without a mail and log one rate-limited WARN.
  - **Owner change.** Changing a vehicle's owner deletes the push registrations of every user who is not the new owner (section 9.1, SEC0-6; confirmed by the owner 2026-12-18).
  - **Mail rate.** A confirmation mail is account mail: it uses the account queue and counts in `mail.max_per_minute` and in the 20 per recipient per minute, like a password reset. It is never evicted by notification mail.
  - **Import.** `import-perl` imports email targets as verified (`verified: true`): they were in use in Perl, and a mail to every owner at cut-over would be noise (section 18). Targets that an app or the `p` command registers with another type have no `verified` member.
- **Expo message and receipts.** The Expo message has the notification id, the subtype, a priority and, for a registration made over HTTP v2, an Android channel. The server reads the Expo receipts and deletes a registration that Expo reports as `DeviceNotRegistered` (section 33.2).
- **Unused registrations.** A registration that the app has not renewed for `[limits] push_reminder_days` gets one reminder, and one that is `push_remove_days` old and was reminded is removed (section 33.13).
- **Delivery** runs off the hot path: a bounded queue of 10,000 messages, 8 workers, and a 15 s timeout per send.
- **Live delivery is not yet proven.** The APNS and FCM senders are implemented against the documented APIs, but they have not been tried against Apple or Google. The owner deferred live push in stage 4.
- **Mail.** Outgoing mail has a global rate, `mail.max_per_minute` (default 60), on top of the 20 per recipient per minute. The outbox is two bounded queues of 256 jobs each: account mail (password reset, email verification, confirmation of an email notification target) and notification mail. A notification mail never evicts an account mail; a full queue drops its own oldest job. Account mail is sent first. A third class, **bulk mail** (category mail and the digest, section 26.14), has its own queue of `[limits] bulk_mail_queue` jobs (default 20000) and its own send rate, `[limits] bulk_mails_per_minute` (default 60). It does not use the 256-job queues and takes no slot of `mail.max_per_minute`, so bulk mail never evicts or delays an alert, a ticket mail or an account mail (section 31, N4). The 20 per recipient per minute still applies to it. A full bulk queue drops its own oldest job and counts it. The plain-text part of a mail is sent as `8bit` when every line is at most 998 octets, and as `quoted-printable` otherwise. Links are never split across lines.
- **Overflow** (stage-3 orchestrator decisions, pending owner confirmation). The queue is bounded at 10,000 in total, not per worker. When it is full, new work is refused and never dropped silently: the refusal logs one rate-limited WARN and is counted in the `push_dropped` metric. A transient failure is retried twice at 250 ms, then dropped.

## 12. Configuration

**The file.**

- The server reads one TOML file, given by `--config <path>` (default `./ovms-server-x.toml`).
- `ovms-server-x.sample.toml` at the repository root is the complete, commented reference. Nothing loads it.
- `config/` is ignored by git.
- Environment variables named `OVMS_<SECTION>__<KEY>` override the file. They reach single-level keys only. Arrays and nested tables (`[[auth.oidc]]`, `[log.component]`, `[log.vehicle."<id>"]`, `[log.user."<name>"]`) are file-only.

**Sections**

- `[server]`: `data_dir` (default `./data`, git-ignored), `public_name`, `trusted_proxies`, `strict_secret_perms`
  - `public_name` is the server's display name in the web UI, in emails and in passkey prompts. Default `OVMS Server`.
- `[v2]`: `listen`, `tls_listen`, `allow_password_on_plaintext`
- `[mqtt]`: `listen`, `tls_listen`, `message_expiry_interval`, `allow_password_on_plaintext`
  - `allow_password_on_plaintext` (default `true`, hot-reloads) is the MQTT counterpart of `[v2] allow_password_on_plaintext` (section 8.2; section 30, D8).
- `[http]`: `listen`, `tls_listen`, `public_url`, `redirect_to_https`, `cors_origins`, `v1_session_seconds`, `map_tile_url`, `map_attribution`, `catalogue_url` (section 33.14), `ui_path`
  - `ui_path` (default `/`) is the path under which the web UI, its assets and its routes are served (section 15). It is hot-reloadable.
- `[tls]`: `chain_file`, `key_file`
- `[core_db]`: `backend`, `url`, `password_file`, `max_connections`
- `[history]`: `backend` (built-in default `none` when the key is absent; the sample config sets `sqlite`, decision 22), `url`, `password_file`, `max_connections`, `max_lifetime_days`, `max_rows_per_vehicle`, `log_records_seconds`, `notification_days`, `queue_records`, `queue_bytes`, `drain_seconds`, `queue_records_per_vehicle`, `expiry_batch_rows`, `expiry_batch_pause_ms`, `sample_metrics`, `sample_minutes`, `sample_days`
  - `sample_metrics` (default `v.b.soc`, `v.b.soh`, `v.b.range.est`, `v.b.temp`, `v.b.12v.voltage`, `v.b.12v.voltage.ref`, `v.b.12v.current`, `v.p.odometer`; at most 32 names), `sample_minutes` (default 15; `0` = off) and `sample_days` (default 90; at least 1) set the metric history (section 33.6). All three hot-reload. A position metric, a `v2.` name or an invalid name in `sample_metrics` is a config error that names the metric.
  - `queue_records_per_vehicle` (default 256) is the share of the `H` queue that one vehicle may hold (section 7.5). It is read once at startup; a reload that changes it is refused. `expiry_batch_rows` (default 5000) and `expiry_batch_pause_ms` (default 100) shape the hourly expiry sweep (section 7.5). Both hot-reload.
  - `log_records_seconds` (default 86400, `0` = off) is the lifetime of the per-message log history (section 7.5), the Perl `[log] history` key. It is hot-reloadable.
  - `notification_days` (default 30; `0` = notifications are not written to history) is the lifetime of the `*-Log-Notification` records (sections 7.5 and 26.14), the Perl `[push] history` key in days. It is hot-reloadable and applies to the next notification.
  - `queue_records` (default 8192) is the size of the `H` write queue (section 7.5). It is read once at startup; a reload that changes it is refused.
  - `queue_bytes` (default 64 MiB = 67108864; `0` = no byte limit) is the byte budget of the `H` write queue (section 7.5). It is read once at startup; a reload that changes it is refused. Shard channels hold `queue_records / 8` each.
  - `drain_seconds` (default 30) is how long the history writers drain the queue at shutdown (section 7.5). It is read once at startup; a reload that changes it is refused.
  - `max_connections` is the store pool size. Default 8 for sqlite and 32 for mysql. It is logged at startup.
  - `max_lifetime_days` (default 365, `0` = no clamp) and `max_rows_per_vehicle` (default 1000000, `0` = no cap) are the history limits (sections 7.5 and 14). Both are hot-reloadable.
- `[auth]`: `registration`, `email_verification`, `captcha`, `captcha_cost`, `app_redirects`, `app_code_seconds`, `jwt_key_file`, `data_key_file`, `[[auth.oidc]]`, `[auth.stopforumspam]`
  - `app_redirects` (default `["com.openvehicles.ovmsx:/sign-in"]`; empty = browser sign-in for the app is off) lists the redirect addresses that the app may use, and `app_code_seconds` (default 60; at least 10, at most 600) is the life of a one-time code (section 33.3). Both hot-reload. An entry of `app_redirects` must have a scheme that contains a period, or be an `https` address. Any other entry is a config error.
  - `captcha_cost` (default 1000; ten times the built-in cost of 100 before revision 11; hot-reloads) is the number of SHA-256 rounds of a challenge (sections 9.1 and 30, D20).
  - `captcha` is `"altcha"` or `"off"`, default `"altcha"` (section 9.1). With `"off"`, `auth.captcha` answers `404` `not_found`. Test and e2e configs set `"off"`, and one e2e step runs with it on.
  - `[auth.stopforumspam]`: `enabled` (default `false`), `api_key_file` (empty by default; needed only for reporting), `min_confidence` (default 50) and `timeout_seconds` (default 5) (section 9.1).
- `[mail]`: `from`, `smtp_host`, `smtp_port`, `smtp_tls`, `username`, `password_file`, `transport` (stage 3), `sink_dir` (stage 3), `max_per_minute`
  - `max_per_minute` (default 60) is a global limit on outgoing mail (section 11). It is hot-reloadable. Confirmation mails for email notification targets count in it (section 11).
  - `transport` is `"smtp"` (default) or `"sink"`. `sink` writes each message as an `.eml` file into `sink_dir`, for tests and development; nothing is sent.
  - `sink_dir` defaults to `<server.data_dir>/mail-sink`.
- `[push_apns]`: `key_file`, `key_id`, `team_id`, `bundle_id`
- `[push_fcm]`: `credentials_file`
- `[push_expo]`: `receipt_check_minutes` (default 15; `0` = no receipt check; hot-reloads; section 33.2)
- `[push_remote]`: `allowed_users`, `hub_url`, `username`, `key_file`
- `[limits]`: the key names in the sample and in section 14. The keys of the grant, forum, ticket and attachment rules, with their defaults:
  - `grants_per_hour` 20, `grants_per_vehicle` 10, `grant_max_days` 30 (section 8.4);
  - `command_ref_minutes` 10 (`0` = off): how long the server holds a `client_ref` of `vehicle.commands.create`; it hot-reloads (section 33.4);
  - `command_refs_per_user` 512 (`0` = no cap; hot-reloads): the live `client_ref` references one user holds at most (section 33.4);
  - `forum_posts_per_hour` 30, `forum_threads_per_hour` 10, `new_account_hours` 24, `new_account_posts_per_hour` 3, `reports_per_hour` 10, `search_per_minute` 20 (section 26.9);
  - `tickets_per_day` 5, `ticket_posts_per_hour` 30 (section 26.9);
  - `edit_window_hours` 24 (`0` = no limit): how long after posting the author may edit or delete a post; it hot-reloads (sections 26.7 and 26.14);
  - `deleted_content_days` 30 (`0` = off): how long after its deletion a soft-deleted post keeps its body, revisions and attachments; it hot-reloads (section 26.14);
  - `category_mails_per_day` 20: immediate category mails per user and UTC day; it hot-reloads (section 26.14);
  - `list_metrics_max` 16 and `metric_names_max` 64: the most names that `vehicles.list` (`metrics`) and `vehicle.metrics.list` (`names`) take; both hot-reload (section 33.5);
  - `bulk_mail_queue` 20000 (read once at startup, not reloadable) and `bulk_mails_per_minute` 60 (hot-reloads): the bulk mail class of section 11 (section 31, N4);
  - `uploads_per_hour` 30, `attachment_max_bytes` 10 MiB (10485760), `attachment_quota_bytes` 200 MiB (209715200) (section 26.8);
  - `push_confirm_per_hour` 10 (`0` = no limit): confirmation mails for email push targets, per user (sections 11 and 14);
  - `broadcast_pushes_per_minute` 600 (`0` = no pacing; hot-reloads): the paced sender of admin broadcasts and unused-registration reminders (sections 14, 33.12 and 33.13);
  - `push_reminder_days` 90 and `push_remove_days` 100 (`0` = no reminder, and never remove; remove must be above reminder when both are set; hot-reload): unused phone registrations (sections 14 and 33.13);
  - `push_registrations_per_minute_per_user` 60 (`0` = no limit; hot-reloads): Expo registrations over HTTP v2, per user (sections 14 and 33.1);
  - `api_keys_per_user` 50 (`0` = no limit): API keys and legacy v1 tokens of one user together; it hot-reloads (section 14);
  - `appdata_bytes` 65536 (the serialised data of one app settings document; 1 to 1,000,000, refused outside the range at load) and `appdata_keys` 32 (documents per user; at least 1, refused below at load); both hot-reload (section 33.9);
  - the stage 7 keys, each with its default, whether it hot-reloads and its decision, are in the table "Stage 7 limits" of section 14 (`messages_per_second`, `bytes_per_second`, `device_login_per_minute`, `login_streak_reset_minutes`, `totp_failures_per_day`, `reset_mail_minutes`, `grant_mails_per_grantee_day`, `ws_access_recheck_seconds`, `mp_first_line_seconds_busy`, `previews_per_minute`, `uploads_concurrent`, `handler_timeout_seconds`, `db_acquire_seconds`, `ws_outbound_total_bytes`, `sessions_per_user`, `connections_per_account`, `push_registrations_per_minute`). `hash_permits` now defaults to the number of cores minus 1 (minimum 1); 0 or unset means that default.
- `[support]`: `auto_close_days` (default 14) and `module_summary_timeout_s` (default 20): how long a new ticket waits for the module summary of its vehicle (section 26.13). Both are used only with the `support` feature (section 26.5).
- `[forum]`: `gravatar` (default `true`, section 26.12), `gravatar_cache_minutes` (60), `gravatar_cache_entries` (10000), `gravatar_cache_bytes` (67108864, 64 MiB in total), `gravatar_timeout_seconds` (5), `gravatar_fetches_concurrent` (4), `max_nesting` (20), `spammer_max_age_days` (30) (section 30, D12, D15, D29), `digest_hour_utc` (default 6, 0 to 23, hot-reloads): the UTC hour of the daily category-mail digest (section 26.14), and `notice` (string, default empty, hot-reloads): a one-line banner on every forum page while it is not empty (section 26.14). Section 31 adds `revisions_per_post` (default 50, hot-reloads: the most revisions one post keeps, section 26.14, N10) and `feed_cache_bytes` (default 33554432 = 32 MiB, read once at startup, and a reload that changes it is refused: the byte bound of the feed cache, section 26.14, L2). `gravatar`, `gravatar_cache_minutes`, `max_nesting` and `spammer_max_age_days` hot-reload; the cache size keys (`gravatar_cache_entries`, `gravatar_cache_bytes`) and `gravatar_fetches_concurrent` are read once at startup, and a reload that changes them is refused; `gravatar_timeout_seconds` hot-reloads for the next fetch.
- **Sections of a feature that is not built.** The config parser uses `deny_unknown_fields`, so the `[forum]` and `[support]` structs exist in every build. In a build without the feature the section is accepted and ignored, with one startup WARN (component `config`), so one config file works with either build.
- `[log]`: `level`, `format` (`text` or `json`), `[log.component]`, `[log.vehicle."<id>"]` and `[log.user."<name>"]` (each with `level`)
- `[democar]`: `enabled`, `owner`, `public`, `commands_per_minute`, `pushes_per_hour`
- `[metrics]`: `forget_after`, `persist_interval_seconds`
  - `persist_interval_seconds` (default 10) is the write-behind interval of the persisted vehicle records (section 7.6). It is hot-reloadable.
- `[mcp]`: `enabled`, `raw_console`, `command_wait_seconds`. The section is optional.
  - `enabled` (default `true`): with `false`, `POST /api/v2/mcp` answers `404` (section 32).
  - `raw_console` (default `false`): lists and allows the `run_console_command` tool (section 32, O3).
  - `command_wait_seconds` (default 5): how long an MCP action waits for the command result (section 32, M7).
  - All three hot-reload. A reload applies to the next request. A tool list already sent to a client is not recalled.
- `[notify]`: `vece_dir` (default empty: the embedded `vece/*.vece` tables, section 7.3)

The key names are those in `ovms-server-x.sample.toml`, which also lists every default.

**Empty values.** An empty `auth.jwt_key_file` or `auth.data_key_file` means `<data_dir>/jwt.key` or `<data_dir>/data.key`, generated at first run if missing (for `data.key`, only when the store holds no sealed rows, section 9.2). An empty `core_db.url` or `history.url` means a SQLite file `ovms.db` or `history.db` in `data_dir`. An empty `password_file` means no password.

**Production stores** (owner, 2026-12-20). Production uses MariaDB for both stores: `[core_db] backend = "mysql"`, and the history in a database of its own (`[history] backend = "mysql"`, its own `url`). SQLite history stays supported and is the default of the sample config for small installs.

**Secrets.** Secrets are always referenced as file paths. A secret file that is readable by group or other gives a startup WARN, or a fatal error when `strict_secret_perms = true`. Mode 0600 is the expected mode. This includes `auth.oidc.key_file`, the Apple `.p8` signing key (section 9.2).

**Hot reload.**

- **Triggers:** `SIGHUP` on Unix, or the admin operation `server.reload`, which works on every platform. The server writes no PID file and has no IPC. The `--pid-file` of `import-drupal-forum --live` (section 26.14) names a file that the operator keeps.
- **What a reload re-reads:** the whole file. Every key that is not refused below takes effect. In a forum build `SIGHUP` also reloads the in-memory forum state: the category tree and every other forum cache, with the feed and sitemap caches (section 26.14). `server.reload` does the same. The main keys are:
  - certificates;
  - log levels;
  - limits, including `history.max_lifetime_days` and `history.max_rows_per_vehicle`;
  - registration and verification policy;
  - mail;
  - push;
  - OIDC providers;
  - the demo car;
  - `public_url`;
  - CORS;
  - `trusted_proxies`, `redirect_to_https`, `allow_password_on_plaintext` (`[v2]` and `[mqtt]`), `v1_session_seconds`, `map_tile_url`, `map_attribution`, `catalogue_url` and `forget_after`.
- **What it refuses:** a change to a listen address, to a database engine or URL, to `server.data_dir`, or to `auth.jwt_key_file`, `auth.data_key_file`, `core_db.password_file`, `history.password_file`, `core_db.max_connections`, `history.max_connections`, `history.queue_records`, `history.queue_bytes`, `history.drain_seconds`, `history.queue_records_per_vehicle`, `limits.db_acquire_seconds`, `limits.uploads_concurrent` or `limits.bulk_mail_queue`, or `[forum]` `gravatar_cache_entries`, `gravatar_cache_bytes`, `gravatar_fetches_concurrent` or `feed_cache_bytes`. `mail.*` file paths are read once at start; a changed path is ignored on reload. The reload is refused with an ERROR and the running settings are kept.
- **Invalid files:** an invalid file is refused as a whole.
- **All or none** (section 31, L15). A reload builds and checks every part first (TLS, limits, OIDC providers, mail, the forum state), and only then applies them all. When any part fails, nothing is applied, the running settings stay as they were and one ERROR is logged. A failure in `mail.apply` therefore leaves TLS, limits and OIDC unchanged.
- **Unsafe values.** Config that disables a protection loads, with one WARN per key at startup and at reload: `trusted_proxies` or `limits.exempt_cidrs` containing a `/0` (`0.0.0.0/0` or `::/0`); `mail.smtp_tls = "none"` with a `username`; a plain (non-TLS) HTTP listener bound to a non-loopback address. The e2e expected-WARN list includes these.
- **Connections:** existing connections are never dropped.

## 13. Logging

**Line format.** Every line goes to STDOUT, one event per line, and is flushed:

```text
<YYYY-MM-DDTHH:MM:SS.mmmZ> <LEVEL> <component> <conn> <subject> <message>
```

| Field | Content |
| :-- | :-- |
| `<LEVEL>` | `ERROR`, `WARN`, `INFO`, `DEBUG` or `TRACE` |
| `<component>` | One of `server`, `config`, `core`, `store`, `history`, `auth`, `v2`, `mqtt`, `http`, `ws`, `push`, `mail`, `discuss`, `democar` |
| `<conn>` | `#<id>@<peer>/<proto>` for a connection, for example `#412@203.0.113.9:51122/mp-c`, where `<proto>` is `mp-c`, `mp-a-0`, `mp-a-1`, `mp-b`, `mp-ws`, `mqtt`, `mqtts`, `mqtt-ws`, `mqtt-wss` or `http`. `-` otherwise. A WebSocket on an HTTP listener (`/api/v2/ws`) keeps `http`; only the component is `ws` |
| `<subject>` | `<vehicle>`, `u:<user>`, `<vehicle>/u:<user>`, or `-`. A subject that has been claimed but not yet authenticated ends in `?` (for example `DEMO?`), so per-subject levels also cover failed logins |

`<conn>` and `<subject>` are escaped and cut like the message, because the subject carries an unauthenticated claim. In the text format the subject is written in double quotes when it contains a space or a double quote (the quote is escaped as `\"`), so a subject cannot be mistaken for the fields around it (security review sec0, SEC0-9). The JSON format is unchanged. A message is cut at 1,024 characters.

**Component `discuss`.** It is used by the forum and support features (section 26). Every moderator action is one INFO line that names the moderator and the target. Grant lines use component `core` (section 8.4). A StopForumSpam refusal is an INFO line with component `auth` (section 9.1).

`log.format = "json"` writes the same fields as JSON members (`peer` and `proto` as separate members).

**Levels.**

| Level | Meaning |
| :-- | :-- |
| `ERROR` | Abandoned, or a person needs to act |
| `WARN` | Failed and recovered: a refused login, a protocol error, a replaced connection, an overflow |
| `INFO` | Major events: startup and listeners, reload, a session authenticated or ended (with duration and reason), a command and its result, an account or vehicle created or deleted |
| `DEBUG` | Routine detail: TCP accept, message summaries, HTTP requests (path only) |
| `TRACE` | Decoded protocol frames |

**Which level applies.** The most specific setting wins:

1. `[log.vehicle."<id>"]`
2. `[log.user."<name>"]`
3. `[log.component]`
4. `log.level` (default `info`)

All of these hot-reload. The setting is implemented as `tracing` spans carrying `conn`, `vehicle` and `user`, plus a layer that reads them and looks the level up in a table that reload swaps out.

**Always redacted.** These values are never written:

- passwords, password hashes (`password_hash`), tokens and API keys, including `session.hello` `params.token`;
- the `Authorization` and `Cookie` headers;
- digests and session keys;
- TOTP codes;
- vehicle passwords;
- the command parameters listed in section 7.4;
- query strings.

**Text from peers** is escaped (control characters become `\xNN`) and cut to 128 characters.

**Authentication failures** are each written as one WARN line that includes the peer, so fail2ban can act on them. A failed `auth.reauth` is one of them. An HTTP v1 or v2 failure is logged with component `http`, and a WebSocket one with component `ws`; both carry proto `http` (`WARN ws #12@203.0.113.9:51122/http - authentication failed`). Only connection-cap refusals and write failures are rate-limited (with `governor`, one line per key per minute plus a count).

## 14. Security and resource limits

Every limit is configurable under `[limits]`, with the key names of the sample, and the defaults below hold from stage 1.

**Connections**

| Limit | Default |
| :-- | :-- |
| Connections per listener | MP 12000, MQTT 12000 (including `/mqtt` WebSockets), HTTP 1500, WS 3000 (section 30, D32: sized for the 10k target with headroom) |
| Connections per account (E2) | 32 per protocol (`[limits] connections_per_account`) |
| Concurrent connections per source address | 64 |
| New connections per source address | 20 /s |
| Pre-authentication connections per listener | 512 |
| Pre-authentication connections per source address (`limits.pre_auth_per_source`; IPv4 /32, IPv6 /64) | 16 |

- A connection stops being pre-authentication when MP login succeeds; when the first HTTP request head is complete; and, for WS, when `session.hello` is accepted or the upgrade carried a valid credential.
- Source addresses are taken after PROXY or `X-Forwarded-For` processing. A peer in `trusted_proxies` is not subject to the per-address caps on its own address on the HTTP listeners; the caps apply to the `X-Forwarded-For` address of each request. `limits.exempt_cidrs` lists addresses exempt from the per-address caps. An IPv6 client is counted by its /64 prefix, and an IPv4-mapped IPv6 address is counted as its IPv4 address.
- Connections over a cap are refused at accept. A new connection over `limits.pre_auth_per_source` is closed at once. The key is hot-reloadable.
- At startup the server logs the process file-descriptor limit, with a WARN if it is below 2 × the sum of the caps.

**Timeouts**

| What | Timeout |
| :-- | :-- |
| TLS handshake (inside the connection task, never in the accept loop) | 60 s. A v3 module takes about 11 s to check an ECDSA chain (measured in production, 2027-01-01) |
| MP first line | 15 s; 5 s while the listener's pre-authentication pool is more than half full (`mp_first_line_seconds_busy`, section 30, D28) |
| MQTT CONNECT | 10 s; the busy deadline applies (D28) |
| WS hello | 10 s (`ws_hello_seconds`). Not busy-aware: the busy deadline of D28 does not apply to it |
| HTTP headers | 10 s; the busy deadline applies (D28) |
| HTTP body | 30 s |
| Handler (whole request, every route except `POST /files` and `GET /api/v2/ws`) | 10 s (`handler_timeout_seconds`), `503` on expiry (section 30, D32) |
| Store pool acquire | 5 s (`db_acquire_seconds`; was 30 s), `503` on expiry |
| Write (every transport, including HTTP responses and WebSocket) | 30 s |

**Sizes**

| What | Maximum |
| :-- | :-- |
| MP line | 64 KiB |
| HTTP headers | 16 KiB |
| HTTP body | 64 KiB (1 MiB for the push hub). Before the session is checked, a support form or reply body is read only up to this cap (`http_body_bytes`); the larger discussion caps apply after sign-in (section 30, D31). `POST /files` is the exception: the generic 64 KiB buffer does not apply, and the handler reads at most `attachment_max_bytes` (default 10 MiB) + 64 KiB of framing within 120 s, after it has checked `Origin`, the sign-in, the `uploads_concurrent` gate (`503`), the upload rate (`429`), the quota (`403`) and `Content-Length` (`413`), in that order (section 26.8) |
| WS inbound message | 1 MiB |

**MQTT**

| Limit | Default |
| :-- | :-- |
| Packet | 256 KiB |
| Retained payload outside `metric/` | 16 KiB |
| Retained bytes per user outside `metric/` | 8 MiB (`[limits] retained_bytes_per_user`, default 8388608). A retained publish over the budget is forwarded but not retained, and logged once |
| Subscriptions per client | 100 |
| In-flight messages | 32 |
| `max_mqueue_len` | 8,192 (drop-oldest for QoS 0, counted) |
| Delivery queue per session | 8 MiB. QoS 0 messages are evicted oldest first until the new one fits. If only QoS 1/2 messages remain over the cap, the subscriber is disconnected (MQTT 5 reason 0x97 quota exceeded; MQTT 3 the connection is closed) rather than losing them silently. A single message larger than the cap is not queued |
| App peers per vehicle | 32 (MQTT `client/<cid>/active` peers) |
| `/mqtt` WebSocket message | 256 KiB packet + 64 bytes framing slack |
| `retained_per_subscribe` | 5,000 |
| Topic aliases | 32 in each direction |
| Minimum keepalive | 30 s (keepalive 0 is refused) |
| `max_session_expiry_interval` | 0 (vehicles resend everything) |

A test sends the remaining-length sequence `80 80 80 7F` and expects a clean refusal. The server logs a WARN `packet too large` for an over-long packet and `remaining length refused` for that sequence. Both texts come from our own header check in `ovms-mqtt` (`cap_header`), before rmqtt sees the stream; they are not a contract.

**No unbounded growth.** No unbounded queue or map is keyed by client input. A throttle map or log rate limiter at its cap evicts expired entries first and then the least recently used entry, in constant time (section 30, E9). Per-line work is bounded too: no step is quadratic in the line length or in the number of lines per read.

**Rate limits** (`governor`). A request over a limit is answered `429` with `Retry-After`. The numbers are defaults that the owner may change. The discussion limits (the `[limits]` keys of section 26.9) are read once at startup and are not reloaded, except `edit_window_hours`, `deleted_content_days` and `category_mails_per_day`, which hot-reload:

| Limit | Default | `[limits]` key |
| :-- | :-- | :-- |
| Login (also `auth.app.token`, section 33.3) | 10 /min per source IP | `login_per_minute` |
| Registration | 5 /hour per source IP | `registration_per_hour` |
| Password reset (`auth.resendVerification` shares this budget). Never answered `429`: a request over the limit is answered `204` and sends no mail (section 9.1, section 30, D18) | 5 mails /hour per account | `password_reset_per_hour` |
| TOTP code checks: only a request that carries a TOTP or recovery code counts (login, re-auth, inline, `me.totp.confirm`, `me.totp.disable`). `me.totp.setup` and a first login step without a code do not count (device checkpoint 2026-12-17) | 5 /min per account | `totp_per_minute` |
| App settings (section 33.9; the config load refuses `appdata_bytes` outside 1 to 1,000,000 and `appdata_keys` below 1; both hot-reload) | 64 KiB of data per document and 32 documents per user | `appdata_bytes`, `appdata_keys` |
| Commands | 30 /min per vehicle, and 30 /min per principal | `commands_per_minute_per_vehicle`, `commands_per_minute_per_principal` |
| Command references (`client_ref`; held in memory; `0` = off; hot-reloads; section 33.4) | 10 min | `command_ref_minutes` |
| Command references per user (`client_ref`; a new reference over the cap is `429` with `Retry-After`; `0` = no cap; hot-reloads; section 33.4) | 512 | `command_refs_per_user` |
| Metrics named in one `vehicles.list` (`metrics`; section 33.5; hot-reloads) | 16 | `list_metrics_max` |
| Metrics named in one `vehicle.metrics.list` (`names`; section 33.5; hot-reloads) | 64 | `metric_names_max` |
| Notification sends (`vehicle.notify.send` only; stage 3, pending owner). Notifications from a module are never limited, as in Perl | 20 /min per vehicle | `notification_sends_per_minute_per_vehicle` |
| Push hub deliveries | 60 /min per key | `push_deliveries_per_minute` |
| HTTP v1 requests | start 120, regain 60 /min, cap 240, per client address (section 8.3) | `v1_rate_burst`, `v1_rate_per_minute`, `v1_rate_max` |
| Push confirmation mails (`vehicle.push.create`, `vehicle.push.resend`, MP `p` and MQTT push registration together; `0` = no limit) | 10 /hour per user | `push_confirm_per_hour` |
| API keys (`me.keys.create`, `POST /api/token`; modern keys and legacy v1 tokens of a user count together; `0` = no limit) | 50 per user | `api_keys_per_user` |
| Grant creations | 20 /hour per owner; 10 active per vehicle; at most 30 days long | `grants_per_hour`, `grants_per_vehicle`, `grant_max_days` |
| Forum posts | 30 /hour per account | `forum_posts_per_hour` |
| Forum threads | 10 /hour per account | `forum_threads_per_hour` |
| Forum posts of a new account (younger than `new_account_hours`, default 24): no links, no attachments | 3 /hour | `new_account_posts_per_hour` |
| Tickets | 5 /day per account | `tickets_per_day` |
| Ticket posts | 30 /hour per account | `ticket_posts_per_hour` |
| Category mails (immediate; the rest wait for the digest, section 26.14) | 20 /day per user | `category_mails_per_day` |
| Reports | 10 /hour per account | `reports_per_hour` |
| Uploads | 30 /hour per account; 10 MiB each; 200 MiB per account in total | `uploads_per_hour`, `attachment_max_bytes`, `attachment_quota_bytes` |
| Forum search | 20 /min per source address | `search_per_minute` |

A discussion request over a limit answers `429` `rate_limited` with `Retry-After`, and the page shows the message.

**MCP (section 32).** `POST /api/v2/mcp` is an ordinary HTTP v2 route. The header size, the body cap (`http_body_bytes`, 64 KiB), the header and body times, the connection caps and the handler timeout of this section apply to it. It has no limit of its own. Each tool call runs one existing operation, so the command rate limits (30 /min per vehicle and 30 /min per principal) apply to every action tool and to `run_console_command`. A command refused by a limit comes back as a tool result with `isError: true`, not as HTTP `429`.

**Stage 7 limits** (owner, 2026-12-20; section 30). All are `[limits]` keys unless the table names another section. "Reload" says whether a reload changes the running value.

| Limit | Default | Key | Reload | Decision |
| :-- | :-- | :-- | :-- | :-- |
| Messages per second, per MP session and per MQTT client | 50 | `messages_per_second` | yes | D25 |
| Bytes per second, per MP session and per MQTT client | 65536 | `bytes_per_second` | yes | D25 |
| History queue share of one vehicle (`[history]`) | 256 records | `history.queue_records_per_vehicle` | no (startup) | D25 |
| Device logins (MP-C, MQTT modules) per source address | 60 /min | `device_login_per_minute` | yes | D26 |
| Failure streak resets after no failure for | 15 min | `login_streak_reset_minutes` | yes | D26 |
| Wrong TOTP codes per account in 24 h before a 1 h lock and an owner mail | 20 | `totp_failures_per_day` | yes | D17 |
| One reset or verification mail per identifier per | 10 min | `reset_mail_minutes` | yes | D18 |
| Grant mails per grantee and UTC day | 5 | `grant_mails_per_grantee_day` | yes | D21 |
| Access re-check of WS subscriptions | 30 s | `ws_access_recheck_seconds` | yes | D22 |
| First MP line, MQTT CONNECT wait and HTTP header wait while the pre-authentication pool is over half full (`min(busy, normal)`; not the WS hello) | 5 s | `mp_first_line_seconds_busy` | yes | D28 |
| Markdown previews per user | 30 /min | `previews_per_minute` | no (startup, a discussion limit) | D29 |
| Concurrent uploads, global | 4 | `uploads_concurrent` | no (startup) | D31 |
| Handler timeout | 10 s | `handler_timeout_seconds` | yes (new requests) | D32 |
| Store pool acquire timeout | 5 s | `db_acquire_seconds` | no (startup) | D32 |
| WS outbound bytes, all connections together. The connection whose enqueue would exceed the cap is closed at once with close code 4429 | 536870912 (512 MiB) | `ws_outbound_total_bytes` | yes | D32 |
| Sign-in sessions per user | 50 | `sessions_per_user` | yes | E1 |
| Connections per account (not for `DEMO` over MP) | 32 per protocol | `connections_per_account` | yes (checked at each new connection; existing connections stay) | E2 |
| Push registrations per MP session | 10 /min | `push_registrations_per_minute` | yes | E3 |
| Days before an unused phone registration is reminded (`0` = no reminder) | 90 days | `push_reminder_days` |
| Days before a reminded, unused phone registration is removed (`0` = never; above the reminder) | 100 days | `push_remove_days` |
| Admin broadcast and reminder pushes (`0` = no pacing) | 600 /min | `broadcast_pushes_per_minute` |
| Expo registrations over HTTP v2, per user (`0` = no limit) | 60 /min | `push_registrations_per_minute_per_user` |
| Hashing permits | cores − 1, minimum 1 (0 or unset) | `hash_permits` | no (startup) | D27 |
| `[forum]` nesting depth, then plain text | 20 | `forum.max_nesting` | yes | D29 |
| `[forum]` spammer age | 30 days | `forum.spammer_max_age_days` | yes | D12 |
| `[forum]` avatar cache | 60 min; 10000 entries; 64 MiB; fetch timeout 5 s; 4 fetches at once | `forum.gravatar_cache_minutes`, `gravatar_cache_entries`, `gravatar_cache_bytes`, `gravatar_timeout_seconds`, `gravatar_fetches_concurrent` | see section 12 | D15 |
| `[auth]` captcha cost | 1000 | `auth.captcha_cost` | yes | D20 |
| `[history]` expiry sweep | hourly; 5000 rows; 100 ms pause | `history.expiry_batch_rows`, `history.expiry_batch_pause_ms` | yes | D30 |
| Bulk mail queue (category mail and digest) | 20000 jobs | `bulk_mail_queue` | no (startup) | N4 |
| Bulk mail send rate | 60 /min | `bulk_mails_per_minute` | yes | N4 |
| `[forum]` revisions kept per post (the first is kept) | 50 | `forum.revisions_per_post` | yes | N10 |
| `[forum]` feed cache bytes | 33554432 (32 MiB) | `forum.feed_cache_bytes` | no (startup) | L2 |
| MQTT account password on plaintext | allowed | `mqtt.allow_password_on_plaintext` | yes | D8 |

The 64 KiB pre-authentication body cap of D31 is `http_body_bytes`; it has no key of its own. `max_handshaking_limit` of rmqtt is set from `mqtt_connections`. `MemoryMax=` is set in the systemd unit (the value is in the packaging notes). `http_connections`, `mp_connections`, `mqtt_connections` and `ws_connections` keep their reload rule of section 12.

**API key limit** (owner, 2026-12-19). `[limits] api_keys_per_user` (default 50, `0` = no limit, hot-reloads) counts a user's modern keys and legacy v1 tokens together. Creating one more at or above the limit (`me.keys.create`, and v1 `POST /api/token`) answers `409` with problem code `limit_reached` and the detail "Too many API keys. Delete unused keys first." The v2 contract has no admin operation that creates a key for another user, so none is limited. Users that `import-perl` brings in above the limit keep their keys, because the import does not apply the limit (section 18); they cannot create more until they are under it. Reason: Perl had no limit and one script created 12,295 tokens. `last_used_at` is kept current, so a user can see which keys to delete (`me.keys.list`).

**Fixed values.** These are constants, not `[limits]` keys:

| What | Value |
| :-- | :-- |
| Recent re-authentication window (`auth_time`, section 9.2) | 600 s (10 min) |
| Unverified-account purge age (section 9.1) | 7 days |
| Stored `User-Agent` of a sign-in session | 256 octets |

**History limits** (`[history]`, not `[limits]`; reloadable; section 7.5)

| Limit | Default | Key |
| :-- | :-- | :-- |
| Record lifetime, clamped to this many days (`0` = no clamp) | 365 | `history.max_lifetime_days` |
| Rows per vehicle, oldest deleted first by the periodic history sweep, approximate between sweeps (`0` = no cap) | 1000000 | `history.max_rows_per_vehicle` |

They apply to MP `H`/`h`, MQTT aged records, notification records and imported history.

**Pools and queues.** The store pools are `core_db.max_connections` and `history.max_connections` (default 8 for sqlite, 32 for mysql; not reloadable, section 12). The hashing queue is `limits.hash_permits` (cores − 1, minimum 1) and `limits.hash_waiters` (1024) (section 9.2). The `H` history queue is `history.queue_records` (8192) records, written by up to eight writers in batches of up to 50 rows; it drains at shutdown for `history.drain_seconds` (30). Both are read once at startup (section 12). The MySQL history sessions run on READ COMMITTED, and a history store write that fails with an InnoDB deadlock (1213, 40001) is retried once.

**HTTP response headers**

- `Content-Security-Policy: default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: <tile origin>; frame-ancestors 'none'; base-uri 'self'; form-action 'self'`. `base-uri 'self'` (not `'none'`) because the server writes a `<base href>` into the web UI's index page (section 15), and `'none'` would make the browser ignore it (section 31, orchestrator correction to F2). The origin of `http.catalogue_url` joins `img-src`, and with `'self'` it forms `connect-src`, under the same host-source rule (section 33.14). No other image host is allowed: author avatars come from the server itself (section 26.12; section 30, D15, F2). `<tile origin>` is the scheme, host and port (if any) of `http.map_tile_url`, and it must parse as a host-source (`https://host[:port]`). If it does not, the map is turned off (`api.get` reports `map` as `null`) with one startup WARN, and the policy is the one without a tile origin (SEC0-11). When the map is off (`map_tile_url` is empty), the policy is `default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'self'`. A reload that changes the tile URL changes the header for new responses. (Section 25 decision 20.)
- `X-Content-Type-Options: nosniff`
- `X-Frame-Options: DENY`
- `Referrer-Policy: same-origin`
- `Strict-Transport-Security: max-age=31536000`, sent on TLS responses (direct, or `X-Forwarded-Proto: https` from a trusted proxy) and whenever `http.public_url` is `https`
- `Cache-Control: no-store` (on API responses). The feeds, the sitemap and `robots.txt` answer `public, max-age=300`, and the rendered forum pages `no-cache` (section 26.14).
- **Handler headers.** The global layer sets these headers on every response, discussion routes included. A header that a handler has set itself (its own `Content-Security-Policy` or `Referrer-Policy`) is kept and not overwritten.
- **Forum and support pages** are pages of the web UI and carry the same headers and the same Content Security Policy as the rest of this section. `img-src` holds `'self'`, `data:`, the map tile origin and the catalogue origin, and the pages add nothing (no gravatar.com). Post HTML comes from the server's renderer (section 26.4) and is put into the page as sanitised HTML, never built in the browser from Markdown. The rule that a post loads no third-party image is enforced by the Markdown renderer (section 26.4), not by the policy.
- **`/files` responses** also carry `X-Content-Type-Options: nosniff` and `Content-Security-Policy: sandbox` (section 26.8).

**TLS.** TLS 1.2 and 1.3 with the rustls defaults. Development certificates are made by `tools/dev-cert.sh` in `config/`, which is never committed.

**Repository and CI**

- The development private keys that were once committed were purged from history on 2026-11-29.
- CI builds, runs clippy (`-D warnings`) and runs the tests on Linux, macOS and Windows. The smoke test is skipped on Windows. `cargo audit`, `cargo deny` (pinned 0.21.0) and `npm audit --omit=dev` run on Linux and macOS. Workflows are read-only by default (`permissions: contents: read`). The release job alone gets `contents: write`, to attach the release assets. Windows has not yet run on a real runner.
- The minimum supported Rust version (MSRV) is 1.94 (the vendored rmqtt 0.24.0 and rmqtt-net 0.5.0 declare `rust-version` 1.94.0), set as `rust-version` in `Cargo.toml`. `rust-toolchain.toml` uses the `stable` channel. CI builds with stable and has an MSRV job that builds with 1.94.
- `deny.toml` and `.cargo/audit.toml` are in the repository root and list the accepted advisories and licences. The owner accepted the rmqtt dependency advisories on 2026-12-14: heapless 0.7 unsound (RUSTSEC-2026-0574 to 0582), atomic-polyfill, instant and chrono unmaintained, and systemstat under the Unlicense.
- Fuzzing was removed on 2026-12-17 (owner: not required, and not in git). It found and fixed two bugs in stage 4 (`from_tenths` on `i64::MIN`, an O(n²) `LineBuffer` rescan); their regression tests stay in the crates.
- The CI `loadgen-smoke` job runs 500 connections.

## 15. Web UI

**Stack.** `web/` is Vite + React 19 + TypeScript. It has the same libraries, look and behaviour as `~/networkbox/git/nbx-server/ui`, which is a **reference only**: every file is written fresh. It uses:

- shadcn/ui `base-nova` on `@base-ui/react`, with components added through the `shadcn` CLI;
- Tailwind 4 and `tw-animate-css`;
- Inter Variable from `@fontsource-variable/inter`, so there are no external font requests;
- lucide, sonner and recharts;
- `index.css` tokens structured the same way (neutral base, blue primary, `status-*` colours), with values chosen for OVMS;
- a `.dark` class toggle stored in `localStorage`, dark by default, with a `theme.js` that runs before first paint;
- a sidebar and top-bar shell;
- a small router of our own;
- `rpc.ts` and `use-subscription.ts`, written for this project;
- vitest, Testing Library and happy-dom;
- Whitesmiths TypeScript.

**Build and data.**

- The production build is embedded with `rust-embed` and served same-origin at `[http] ui_path` (default `/`).
- **`ui_path`.** The web UI, its assets and its routes live under that path. The server writes a matching `<base href>` into the UI's index page when it serves it, and the UI's router and asset URLs follow it. Every link the server builds to a UI page (verification, password reset, OIDC return) is `[http] public_url` plus `ui_path`. A test with `ui_path = "/app/"` shows that the UI and its assets are served under `/app/` and not at `/`. The openvehicles.com deployment sets `ui_path = "/"`: the web UI is the whole website (section 15.1), and there is no `/app/` path (section 27).
- **Return after sign-in.** The sign-in page accepts a `return_to` query parameter, under the rule of section 9.2, and returns there after sign-in. The forum and support pages use it (section 26.3).
- **App sign-in page.** The route `app-sign-in` under `ui_path` is the page that the app opens in the system browser (section 33.3). It is a public route: a visitor who is not signed in sees the sign-in form at this address.
- **Site frame.** The UI is one site with one frame (section 15.1).
- The UI uses HTTP v2 only: REST for actions and WS subscriptions for live views. It never polls.
- The UI shows a visible state when the connection is lost and reconnects by itself. It returns to sign-in when the session ends. It shows command controls only to a vehicle's owner, to admins and, with the `command` permission, to a grantee.

**Screens.**

- **Public:** the landing pages (a `site` build) and the forum (a `forum` build) (section 15.1), sign-in (password, passkey, OIDC), TOTP, register, verify email, confirm an email notification target (`/verify-target`), password reset.
- **User:** the vehicle list, then a vehicle page with these tabs. The list shows each vehicle's id and name and its online badge (a vehicle granted to the user shows "Shared by <owner>" and the time left), sorts by id (default, ascending, ignoring case), name or status when the user picks a column, and has a "Register a vehicle" button for every user. An empty list says "No vehicles yet." and links to the same form. The form takes the vehicle id, a name, an optional phone, and a password typed twice (or Generate), and shows the answer's `vehicle_password` once. A refusal of the limit shows the server's text. (Reversed 2026-12-17: Perl parity, gaps G1, G3 and G7.)

  | Tab | Contents |
  | :-- | :-- |
  | Status (default) | Connection, activity, SOC and ranges, odometer, 12 V, temperatures and firmware. Charging and driving sections, and command buttons. A location card with a small map (below) |
  | Metrics | Live table: label, raw name, value, age |
  | Shell | Chat-style module console, disabled while the module is offline |
  | History | Records by type |
  | Apps | Connected app peers: interface, client name and version when known, address (owner and admin), connect time (`vehicle.apps.list`). A peer of kind `web` is shown as "Web browser" with the browser and operating system read from `user_agent`, and the caller's own browser is marked "This browser" (`current`). The counts separate the two, for example "Apps 1 · Browsers 2". A grantee's browser appears here like any other peer, with its address (section 8.4) |
  | Notify | Push registrations with last-used time and last error (the `name` of a phone, when it has one, section 33.1), add an email address, delete any registration, test message. An unverified email row shows "Waiting for confirmation" and a Resend button (`vehicle.push.resend`); it gets no test message. The public page `/verify-target?token=…` calls `push.email.verify` and shows the result |
  | Access (owner and admin) | The vehicle's active grants, each with Revoke; a Grant form (username; read, or read and command; 1 hour, 24 hours, 7 days or a custom time up to the `grant_max_days` limit); and the access log (`vehicle.access.list`), live |
  | Vehicle | Name and phone (edit, Save); Show password, Set password and Regenerate (for the owner and admins); Delete. Delete asks the user to type the vehicle id and says: "This also deletes the history of this vehicle and disconnects the module and apps. It cannot be undone." |

- **Grantee view.** On a granted vehicle the grantee sees the Status, Metrics and History tabs. The Shell tab and the command buttons appear only with the `command` permission. There is no Vehicle, Notify, Apps or Access tab (section 8.4).
- **Account:** profile, password, passkeys, linked identities, TOTP, API keys, sessions, delete. The TOTP setup screen says that TOTP protects the web account and HTTP v2, not legacy app logins (MQTT, `MP-A 1`, HTTP v1), which keep accepting the account password, and that an API key with `mqtt` or `v2` permission can replace the password in such an app (section 9.2; section 30, D7). Post authors show the avatar the server serves at `<ui_path>avatar/{user_id}` (section 26.12), and initials when there is no `author_avatar`. The Sessions card lists the sessions (`me.sessions.list`), has Sign out on each row, and a "Sign out all other sessions" button (`me.sessions.deleteOthers`) that asks for confirmation, then reloads the list, which shows only the current session. The button is disabled when there is no other session. (Section 25 decision 21.)
- **Admin:** Server, Users, Vehicles, Broadcast (section 33.12). The Users page edits the `moderator` and `support` flags (section 9.1).
  - **Paged lists** (owner, 2026-12-19). The imported data has 6,200 users and 3,200 vehicles, and loading every page was slow. The Users and Vehicles lists are paged on the server (`users.list`, `admin.vehicles.list`; section 8.4). The page size follows the available screen height: the UI computes it, and there is no config. The UI shows a shadcn/ui Pagination control (Previous, page numbers with an ellipsis, Next) and "Showing X–Y of N", where N is `total`. Search, filters and sort are done on the server, and the UI reloads the list when they change. The Users page has the filters All, Admin, Disabled and No email, and sorts by username, email, created or last login (newest first for the last two). The Vehicles page has the filters All, Online, Offline and Disabled, and sorts by id, name, owner or last seen.
  - **Admin user page.** It has its own tabs: Profile, Vehicles, Sessions, API keys and Security. It no longer shows the admin-level Users, Vehicles and Server tabs. Its Vehicles tab lists that user's vehicles with `admin.vehicles.list?username=`, paged the same way. Every signed-in user can register a vehicle in the web UI (the user's own vehicle list, above). The admin Vehicles page also adds a vehicle for another user and can change a vehicle's owner (`vehicle.update` with `username`). The Change owner confirmation says: "The module is disconnected and reconnects by itself. The car's data stays." (Section 9.1.) After a vehicle is created, the web UI shows its password once. Opening a vehicle from Admin shows the owner's tabs.
- **Web UI connection.** The web UI opens its WebSocket as `/api/v2/ws?client=web` (section 7.2). The server treats it as an app connection, so the module sends updates while a browser is open, but every listing labels it as a browser and not as an app. (Section 25 decision 20.)
- **Location map.** The location card on the Status tab embeds a small map (Leaflet, raster tiles) with a marker at the vehicle. The tile URL and attribution come from `api.get` `map` (section 8.4); the defaults are the OpenStreetMap tile server and `© OpenStreetMap contributors`. When `map` is `null` (`http.map_tile_url` is empty) there is no map, and the card shows the coordinates and the links as before. The attribution is collapsed by default to a small (i) control that expands on click; it stays reachable, as the OSM tile policy requires. OSM's public tile server is for low volume and needs a valid `User-Agent` or `Referer`; an operator with many users should set their own tile server in `http.map_tile_url`. The tile origin is allowed by the CSP (section 14) only when it parses as a host-source (`https://host[:port]`); otherwise the map is off, with one startup WARN (SEC0-11). (Section 25 decision 20.)
- **Connect a module.** The vehicle page shows this panel (on the Status tab, always open while the module is offline). It gives the details a person types into the module, from `api.get` (section 8.4): the server host; the MP ports, plain TCP and TLS (`6867` and `6870` by default; a port that is off is not shown); the vehicle id; a **Show password** button (`vehicle.password.reveal`, owner and admin only; the password is never shown without the click); and the MQTT details: host, the plain and TLS ports (`1883`, `8883`), and the username (the account name) with a note that the MQTT password is the account password or an API key with `mqtt` permission. It says that the apps use the same vehicle password. A user with a space or other special character in the name is told how it is written in a topic (section 7.1).

### 15.1 Site frame

The web UI is the whole website of www.openvehicles.com, served at `ui_path` (default `/`). It replaces the old Drupal site (owner, 2026-12-19, section 28): a read-only website with read-only forums for a visitor who is not signed in, and My OVMS, Support and write access to the forum after sign-in. Every rule below is checked by a UI test.

- **One frame.** Every page of the UI has the same frame: a top bar and the page under it, in the dark theme by default with the shadcn/ui look (the stack at the top of this section), also for static content. This includes the landing pages, the forum and support pages and My OVMS. No page has its own header. The sign-in, register, verify, password-reset and password pages are the exception: they are clean pages without the frame (below).
- **Top bar, signed out,** in this order: Home (the logo), About Us (`/aboutus`), Users (`/users`), Developers (`/developers`), Buy (`/buy`), Forums (`/forum`), Sign in (`web/src/site/frame.tsx:25-34`). The top bar is the order of `NAV`, which is the owner's round ui7 order; the earlier order of this list, with Documentation and Service Status between the items, is out of date.
- **Top bar, signed in,** in this order: Home, About Us, Users, Developers, Buy, Forums, Support (`/support`), My OVMS, then the user name above Sign out. Signed in adds Support and My OVMS, and Sign out takes the place of Sign in (`frame.tsx:25-34, 102, 138-153`).
- **Following is not in the top bar** (owner, 2026-12-21, S3). It is the last tab of the forum index tab bar (section 26.12), and the top bar marks Forums on every forum page, including `/forum/following` (`frame.tsx:58-68`).
- **Footer links.** Documentation (`https://docs.openvehicles.com`), Service Status (`https://status.openvehicles.com`), GitHub and the Developers Mailing List are links in the footer, with the copyright line; they leave the site and are not UI routes. A `site` build adds Privacy Policy (`/privacypolicy`), which is a page of the site (`frame.tsx:209-221`).
- **Built features** (owner, 2026-12-21, S1). The four landing items (About Us, Users, Developers, Buy) are shown only when `api.get` `features` has `site`, Forums only when it has `forum`, and Support only when it has `support` (section 26.1). My OVMS has no feature and is always shown (`frame.tsx:25-34, 38-52`). A build without a feature has no item for it and its URL is an unknown path.
- **Paths.** `/` is the home page (a `site` build). The landing pages are `/aboutus`, `/buy`, `/users`, `/developers`, `/certificates` and `/privacypolicy`; these paths, and the home page, are relative to `[http] ui_path` (`/app/`, `/app/aboutus`, … under `ui_path = "/app/"`) and are not served at the bare paths then. `/forum` and `/support` are the forum and the support pages (section 26.3). My OVMS is `/vehicles`, `/account` and `/admin`, with the paths below them (this section, Screens). The sign-in pages are `/sign-in`, `/register`, `/verify-email`, `/verify-target`, `/reset`, `/reset/confirm` and `/password`.
- **Signed out.** The landing pages and the forum are open to everyone, read-only. `/support`, `/vehicles`, `/account` and `/admin` send a visitor who is not signed in to `/sign-in` with `return_to` (section 9.2). Pressing Sign in and authenticating returns the visitor to `return_to`, or to `/` when there is none.
- **Clean sign-in pages** (owner, 2026-12-31). The sign-in form, registration, the reset and verification pages, the forced password change and the app sign-in page have only the logo and one card: no top bar and no footer. Cancel under the form returns to the forum page that asked for the sign-in, else to the home page; in the app sign-in it returns to the app (section 33.3). The username and email fields turn off the automatic capitals of a phone keyboard.
- **Sign out** ends the session and lands on the home page `/`.
- **Unknown paths** (owner, 2026-12-21, S2). In a build with `site`, an unknown path shows the home page and the address is replaced by `/`. The old Drupal path `/home` is one of them. In a build without `site`, `/`, `/home` and every unknown path go to `/forum` when the build has `forum`, and otherwise to My OVMS (`/vehicles`, which shows the sign-in page to a visitor who is not signed in). A place of a feature the build does not carry is an unknown path and follows the same rule: a landing path without `site`, `/forum` without `forum`, `/support` without `support`. The address is replaced. Until `api.get` has answered, such a page shows "Loading…" and not the home page, so a build without `site` never flashes it (`web/src/session.tsx:151-172, 316-320`; `web/src/shell.tsx:276-278`).
- **Landing pages.** `/`, `/aboutus`, `/buy`, `/users` and `/developers` are React pages written once by hand from the five Drupal landing pages, with the same text and images (section 27.1). The text is in the UI source and the images are files of the UI build. They are English only and there is no content management. `/privacypolicy` is the privacy policy of openvehicles.com, at the address of the old Drupal page, which apps and app stores link to. Its periods and services are those of that deployment: change the text when they change. The home page's logo is the Home link. They are the `site` feature (section 26.1). The server writes only the `<title>` and the description of a landing page into the index page, and only in a build with `site`; without it those paths get the default index head (section 26.14; `crates/ovms-http/src/router.rs:609-615`, `crates/ovms-http/src/site.rs:399-401`).
- **Old articles** (owner, 2027-01-02). `/certificates` carries the CE, RoHS and FCC reports of the old site; the reports are files in `/downloads/`, which Apache serves. Eleven articles of the old site keep their address (`/32018`, `/helpmev2`, `/vuln-tr-20181203a` and so on; the list is `OLD_PAGES` in `web/src/site/old/pages.ts` and `crates/ovms-http/src/site.rs`), with their date and a note that the page is old. They have a title for crawlers and are not in the sitemap.
- **My OVMS** (the vehicle list and pages, the account, the admin screens) keeps its own side menu under the bar. The bar shows the same menu on every page.
- **Phones.** Below 768 px width (the Tailwind `md` breakpoint) the bar folds into one menu button that opens the same items in order. The side menu of My OVMS folds the same way.
- **Look.** The dark and light setting is the one stored in `localStorage` (the stack at the top of this section). The bar has the theme switch.

## 16. Demo car

- **Enabling.** `democar.enabled` defaults to `false`. The sample config sets it to `true`.
- **Vehicle and owner.** The demo vehicle is `DEMO`. Its owner is `democar.owner` (default `demo`), an enabled user with no password. It must not be an existing user that has a password, and the demo car never changes an existing user's hash. `DEMO` and the `democar.owner` name are reserved for non-admins: `vehicles.create` by a non-admin refuses `DEMO`, and no non-admin can take the owner name. The password of a new `DEMO` vehicle is `DEMO`, which every OVMS app knows (owner, 2027-01-02); a vehicle that exists keeps its password, and an admin can change it. The account connection cap does not apply to its app logins (section 8.1). No vehicle other than `DEMO` can be owned by `democar.owner`: `vehicles.create` and `vehicle.update` with that username answer `409` `owner_reserved`, for admins too.
- **How it runs.** It is an **in-process** uplink with source `demo` and the vehicle type `DEMO`. It is a complete car (owner, 2027-01-02): it has every ability that the OVMS-X catalogue knows for a car of one type, all metrics of `docs/api/metrics.json`, and answers the commands of the firmware that a client uses, so that everything can be shown, tried and tested. The code is `crates/ovms-democar`: `sim.rs` is the car, `report.rs` its metrics, `shell.rs` its commands.
  - **Physics in real time.** A 24 kWh battery of 96 cells, charged with 6 to 32 A at 230 V: 1 % takes about two minutes. Power, energy, range and times agree with each other.
  - **Routine.** About every hour it drives the 19 km between Home (Central) and the Office (Sha Tin) in Hong Kong, then it is plugged in and charges to its limit. It does not start a drive below 25 %. The ambient temperature is that of the Hong Kong Observatory.
  - **Visitors.** Everybody shares the car. A change by a visitor delays the next routine drive by 15 minutes, and by 30 minutes at most. Each item that a visitor changed returns to normal by itself: the alarm after 2 minutes, doors and the 12 V battery after 10, everything else after 30, a setting and the charge mode after 24 hours, a weekly climate timer after 7 days. Repeating a change does not prolong it, except for a setting and the charge mode. Below 25 %, stop, unplug and a lower charge are accepted once in two hours. When it is time to drive and a limit or timer of a visitor has left less than 25 %, the car charges to 50 % first. So no single change stops the car for the others.
  - **Charging.** One limit (`config set xdemo suffsoc`), which the charge mode also sets: storage 50, standard 80, performance 90, range 100. Start at or above the limit charges to 100 %. Stop holds for 30 minutes, or until Start. The charge timer lives until it fires.
  - **Lock, valet, HomeLink.** Every PIN is accepted. Code 24 is HomeLink. The Twizy's speed and trip limits are left out, because they use the PIN of lock and valet for something else.
  - **Tester commands.** `demo help` lists them: start or end a drive, plug and unplug, set the charge, open a door, sound the alarm, flatten a tyre, and so on.
  - **No free text.** What a visitor types is never stored as a value of the car and never repeated in an answer.
  - **Notifications.** Only what a visitor caused. They reach the connected apps, of each kind at most 5 at once and then one a minute. At most `democar.pushes_per_hour` are also pushed and stored. The default is 0, because a push reaches every phone that registered for `DEMO`, and old apps register by themselves. A notification (`P`) that an app sends as `DEMO` is dropped, also while the demo car is off: its text would reach all those phones.
  - **Trips** are stored as `*-LOG-Trip` history records, as the firmware does, from 0.5 km.
  - **Publishing.** Changed metrics only: every 10 s while it drives and for 2 minutes after a command, otherwise when a state changes or after a minute. Every 5 minutes one metric of each MP record is sent again.
  - **Restart.** The charge, the odometer and the grid total go on. Everything else starts at Home, parked and plugged in. Command 5 (restart the module) only resets its running time, so that nobody can take the car offline.
  - **Limits.** All its app users are one principal. So its apps of one address (IPv6: one /64) share twice `commands_per_minute_per_principal`, and `democar.commands_per_minute` (default 300, at least 1) holds for all of them together in place of `commands_per_minute_per_vehicle`. A refusal says why. Its commands are in the log and not in `command_audit`, which would grow with every visitor for 90 days.
- **No module as `DEMO`.** Its password is public, so a module login as the `DEMO` of `democar.owner` is refused, also while the demo car is switched off.
- **Public viewing.** `democar.public` defaults to `false`. When it is `true`, any signed-in user can view `DEMO`, but not command it. Public viewing needs `democar.enabled`; a disabled owner or vehicle hides `DEMO` from non-admin viewers. A signed-in viewer gets the read set of a `read` grant (section 8.4) and nothing more: `vehicle.get`, `vehicle.metrics.list`, `vehicle.history.summary`, `vehicle.history.list` and `vehicle.notifications.list`. There are no command lists, no push registrations, no `phone`, and no `access` or `grant` member in `vehicle.get`. An API key is not a sign-in session and does not get it. Public viewing writes no access-log row.

## 17. API documentation

Machine-readable contracts are the only API documents. They live in `docs/api/`.

| File | Standard | Covers |
| :-- | :-- | :-- |
| `http-v1.openapi.yaml` | OpenAPI 3.1 | HTTP v1 |
| `http-v2.openapi.yaml` | OpenAPI 3.1 | HTTP v2 REST, including schemas for every item, document and problem `code`, and the MCP route `mcp.post` |
| `ws-v2.asyncapi.yaml` | AsyncAPI 3.0 | `/api/v2/ws`: session, calls (`$ref` to OpenAPI), subscriptions, close codes, limits |
| `mqtt-v3.asyncapi.yaml` | AsyncAPI 3.0 + MQTT bindings | Topics, access rules, presence, commands, push extension |
| `mp-v2.asyncapi.yaml` | AsyncAPI 3.0 | Session kinds, exact line formats, message codes, field layouts, command translation table |

- **What the schemas can't express** goes in `description` fields, written as CommonMark.
- **Vendor extensions:**
  - `x-subscribable`
  - `x-monitor` (`kind`, `key`, `meta`): how `subscription.update` is formed for a subscribable operation, and for the monitor of `vehicle.commands.create`.
    - `document`: the result is one object, and `key` is a fixed label for `replace`.
    - `list`: a keyed list, and `key` names the row member that identifies a row.
    - `append`: rows are added, never replaced.
    - `meta`: result members that are not rows. It is empty for every operation today.
  - `x-access` (read or write)
  - `x-websocket` (false for operations that are REST only)
  - `x-feature` (a feature name, for an operation that exists only when that feature is built; section 26.1). The `forum.*`, `support.*`, `discuss.*` and `files.*` operations carry it
- **Tooling.** `scripts/api-docs.sh` lints the contracts (`@redocly/cli`, `@asyncapi/cli`) and builds HTML into `target/api-docs/`, using pinned `npx` versions.
- **Guard test.** A Rust test checks that the router's operation table, the OpenAPI `operationId`s and the WebSocket-visible AsyncAPI operations all name the same set. It compares the router with the operations whose `x-feature` is unset or names a built feature, so a feature operation registered in a build without that feature fails the test.
- **Routes outside `/api/v2`.** `files.create`, `files.get`, the three feeds, `site.sitemap`, `site.sitemap.part` and `site.robots` are listed with their real paths and carry `x-websocket: false` and `x-access: read` (`write` for `files.create`). Their response bodies are not JSON (XML, plain text or the file). The guard compares the id, method and path, so it needs no change to tell them from `/api` routes. `site.*` carry no `x-feature`: the `ovms-http` guard lists them in its `PLANNED` list until the router serves them, and the feeds are in the `ovms-discuss` guard `PLANNED` lists until served.
- **MCP is one operation in the contract.** `mcp.post` carries `x-websocket: false` and `x-access: write`. The body is a permissive JSON-RPC 2.0 object. The contract names the MCP specification versions and lists the tools, their arguments, the operation each one runs and the permission it needs, in the description. It does not copy the MCP schemas, and the tool schemas that the server sends to a client are not in the contract (section 32).
- **Discussion operations are in the contract.** The `forum.*`, `support.*`, `discuss.*` and `files.*` operations are in the OpenAPI file with `x-feature` (section 26.1). The forum and support pages are React pages of the web UI and are not operations (section 26.3).

## 18. Repository layout and build

```text
crates/
  ovms-core/      LiveStore, vehicle hub, command router, notifications, registry cache, traits
  ovms-store/     CoreStore + HistoryStore (sqlite, mysql), migrations
  ovms-auth/      passwords, JWT, API keys, sessions, TOTP, WebAuthn, OIDC, secrets at rest
  ovms-v2/        MP codec, crypto, metric tables, sessions
  ovms-mqtt/      rmqtt embedding, RetainStorage adapter, auth/ACL hooks, ingest, projection
  ovms-http/      axum: v1, v2 REST, v2 WS, /apiv2 and /mqtt upgrades, UI embed
  ovms-push/      APNS, FCM, Expo, mail, hub
  ovms-democar/   in-process demo uplink
  ovms-discuss/   forum and support: threads, posts, Markdown, follows, mail, attachments, templates (features forum, support; `site` adds the landing head of its SSR)
  ovms-server-x/  binary: config, reload, logging, listeners, supervision
web/  docs/api/  scripts/  tools/  vece/  ovms-server-x.sample.toml
Cargo.toml  rust-toolchain.toml  deny.toml  .cargo/audit.toml
```

- **Command line.** `ovms-server-x [--config <path>] [--version]` runs the server. One subcommand exists, `import-perl`. A build with the `forum` feature has a second, `import-drupal-forum` (section 26.11). Both can run while the server runs, in the modes below (live imports, owner, 2026-12-20).
- **Version** (owner, 2027-01-01). Releases are numbered `5.0.1`, `5.0.2` and so on. The number is in `Cargo.toml`, and the commit has the annotated tag `v<number>`. `--version`, the log, `server.version` of the APIs and the MP `f` record give:
  - on a tagged commit, the tag without `v`, for example `5.0.1`;
  - after a tag, the tag without `v` plus the `-<n>-g<hash>` of `git describe`, for example `5.0.1-42-g37ea0e7`;
  - with no tag in reach, or with no git (a copied tree), `5.0.<commit or build date YYYYMMDD>-g<hash>`, or `5.0.<build date>-unknown` when the hash is not known.

  `--version` then appends one ` +<feature>` for each built feature, in the order `site`, `forum`, `support` (`BUILT_FEATURES`, `crates/ovms-server-x/src/lib.rs`), for example `5.0.1 +site +forum +support`.
- **Releases.** Pushing the tag makes `.github/workflows/release.yml` test that commit and publish the default build for Linux x86_64 and aarch64, macOS aarch64 and Windows x86_64, with checksums and build provenance. `docs/deploy/RELEASE-NOTES.md` is the text of the release.
- **Features.** The `ovms-server-x` crate has the Cargo features `site`, `forum` and `support`, all off by default. `site` turns on `ovms-http/site` and, with `forum` or `support`, `ovms-discuss/site`; `forum` and `support` each turn on `ovms-discuss` (section 26.1; `crates/ovms-server-x/Cargo.toml:11-13`). `tools/package.sh` builds the default artefacts; `FEATURES=site,forum,support tools/package.sh` builds the openvehicles.com variant (`tools/package.sh:11, 72-83`).
- **Toolchain.** MSRV 1.94 (`Cargo.toml`); `rust-toolchain.toml` selects `stable`.
- **CI** runs as described in section 14. MySQL runs as a service container on Linux. CI builds, lints and tests twice: with default features and with `--features site,forum,support`.
- **UI build.** `build.rs` builds the UI only when `web/dist` is missing or stale.

**`import-perl`**

```text
ovms-server-x import-perl --config <server.toml> --from mysql://user@host:port/db \
    --password-file <file> [--dry-run] [--history | --history-only [--batch-pause-ms <n>]]
```

- **What it does.** It reads a Perl server v3 database (`v3/server/ovms_server.sql`) and creates what is missing in the new CoreStore. It is one-shot and has no HTTP API. It never writes to the Perl database.
- **Server stopped (full mode).** It opens the CoreStore named in `--config` (`[core_db]`, `[auth] data_key_file`, `[server] data_dir`; no new keys) directly, and runs migrations. A running server would not see the new rows in its registry cache, so stop the server first. The command does not detect a running server. The cutover downtime covers only this run for owners and cars (below, the `--history-only` run does the history while the server runs).
- **Source connection.** `--from` carries no password. A URL with a password is refused. The password is read from `--password-file` (a secret file, section 12). TLS is on, `ssl-mode=REQUIRED`; a stronger mode in the URL is honoured, a weaker one is refused. It only runs `SELECT`.
- **History is opt-in.** Without `--history` no history row is read or imported (owner, 2026-12-16), except that every full run reads the oldest `h_timestamp` of each vehicle (a `SELECT` with one `GROUP BY` over `ovms_historicalmessages`; it may take minutes and counts in the cutover downtime) to set the vehicle's `created_at` (section 31, N2). With `--history`, `ovms_historicalmessages` is imported as described below. `--history` with `[history] backend = "none"` is a usage error (exit 2) with a clear message, and nothing is written. `--history` and `--history-only` together are a usage error (exit 2).
- **One bad row never stops the run.** A row that the new store refuses (any validation error: an empty push token or push type, a control character in a vehicle name, and so on) is skipped and reported with the reason `invalid_row` and the name of the field, never the value if it could be a secret. The run goes on and a re-run finishes. Exit 1 stays only for a connection error, a missing table or column, and a store error that is not about one row (for example the database is unreachable). The report is printed in every case, also on exit 1. A failure before the first write (source connection, missing table or column, config or password file) has no report; it prints one line on STDERR. Skip lines are printed again on every run while the row is still refused or kept.
- **Idempotent.** A second run imports nothing and changes nothing. An existing row is kept and never overwritten, even if its values differ. Each row is written on its own, so an interrupted run is finished by running it again.
- **Table mapping** (the natural key is what makes it idempotent):

| Perl table (columns) | New store | Natural key | Rules |
| :-- | :-- | :-- | :-- |
| `ovms_owners` (`name`, `mail`, `pass`, `status`, `deleted`, `changed`) | `users` | canonical username (lower-cased `name`) | A `name` that Drupal 7 accepts (section 9.1) is imported as it is, spaces, `@`, `+` and non-ASCII included; `invalid_username` is only for a name that rule refuses, and for `+`, `.` and `..` (section 9.1). `deleted=1` is skipped. `status=0` creates a disabled user. `mail` is lower-cased, empty is none, an address already used by another user is left empty and reported as `email_taken`. An address that the store rejects as invalid does not stop the run: the user is created with no email and reported as `email_invalid`. `pass` is stored as `password_hash` by the `users.create` path (section 9.1); a value that is not a `$S$` hash (including Argon2id, and an empty `pass`) creates the user with no password and is reported as `hash_unsupported`. Not admin, `email_verified` true, `changed` is `created_at`. The Perl numeric `owner` is not stored. |
| `ovms_cars` (`owner`, `vehicleid`, `vehiclename`, `carpass`, `deleted`, `v_type`) | `vehicles` | canonical vehicle id (lower-cased `vehicleid`) | Owner is found by `owner` to the imported or existing `name`. `carpass` becomes the vehicle password, encrypted (section 9.2), and is kept as it is, at any length, so the module keeps its Perl password until it is regenerated; only an empty `carpass` is skipped. `v_ptoken` becomes the vehicle's `ptoken` (section 7.6). `telephone` becomes `phone` when it fits the rule of section 9.1 (at most 32 characters, digits, spaces and `+ - ( )`); otherwise the vehicle is imported with no phone and the report says `phone_invalid`. `deleted=1`, `v_type` other than `CAR`, an id that breaks the rule of section 9.1 (`.` and `..` included, reported as `invalid_vehicle_id`) and a skipped owner are skipped. A Perl `vehicleid` is trimmed of leading and trailing whitespace first (see "Perl vehicle ids are trimmed" below). `limits.vehicles_per_user` is not applied. `created_at` is the earlier of the car row's `changed` and the oldest `h_timestamp` of that vehicle id in `ovms_historicalmessages` (any row, expired or not; a zero or unreadable timestamp is ignored), so the `created_at` floor of section 7.5 never hides imported history (section 31, N2 B). |
| `ovms_apitokens` (`owner`, `token`, `application`, `purpose`, `permit`, `created`, `lastused`) | `api_keys`, `key_format=legacy` | SHA-256 of `token` (`secret_hash`) | `permit` words map to permissions (section 9.2) and are also kept as `legacy_permit`. `purpose` is `legacy_purpose`, the last 4 characters are `legacy_tail`, `application` is the name. Only the hash is stored. A `permit` word that §9.2 does not map (for example Perl's schema default `none`) is dropped; the key is imported with the permissions of the known words, so a key with none has no permissions, and it is reported as `permit_unknown` with the word escaped, on every run while the key exists. |
| `ovms_notifies` (`owner`, `vehicleid`, `appid`, `pushtype`, `pushkeytype`, `pushkeyvalue`, `lastupdated`, `active`) | `push_registrations` | (user, vehicle, `appid`) | Needs the vehicle to exist or be imported. A row whose Perl `owner` is not the owner of the kept vehicle (for example the second owner of a duplicate vehicle id) is skipped and reported as `owner_skipped`. A push registration is never imported under another user. A row with `active = 0` is skipped and reported as `inactive`; it is never imported as active. An email (`mail`) row is imported with `verified: true`, because it was in use in Perl (section 11, decision 21). |
| `ovms_carmessages` (`owner`, `vehicleid`, `m_code`, `m_valid`, `m_msgtime`, `m_paranoid`, `m_ptoken`, `m_msg`) | `vehicle_records` | (vehicle, `m_code`) | Needs the vehicle to exist or be imported, else `vehicle_missing`. A row with `m_valid=0` is skipped (reported as `inactive`). `m_msgtime` (UTC) is `msg_time`; `m_msg` is the record text, kept as it is and unpacked at the next start (section 7.6); `m_paranoid` and `m_ptoken` are kept. The vehicle's `last_update` is the newest `m_msgtime`. A row for a code that section 7.1 drops is skipped as `invalid_row`. A row whose Perl `owner` is not the owner of the kept vehicle (the second owner of a duplicate vehicle id) is skipped as `owner_skipped`, as for `ovms_notifies`. |
| `ovms_historicalmessages` (`owner`, `vehicleid`, `h_timestamp`, `h_recordtype`, `h_recordnumber`, `h_data`, `h_expires`): rows are imported only with `--history`; every full run also reads the oldest `h_timestamp` of each vehicle (section 31, N2 B) | `history_records` | (vehicle, `record_type`, `record_number`, `timestamp`) | See the history rules below. |

**History import (`--history`).** Perl columns are in `v3/server/ovms_server.sql:113-124`. New columns are in `crates/ovms-store/migrations/history/sqlite/1001_history.sql:13-23` (MySQL `…/mysql/1001_history.sql:14-24`).

- **Datetimes.** Perl datetimes are UTC (Perl writes them with `UTCTime()`, `plugins/system/OVMS/Server/ApiV2.pm:1194` in `v3/server`) and are read as UTC. A zero or unreadable date becomes 0 for `created_at`.
- **Column map.**
  - `vehicleid` becomes `vehicle_id` (as given) and `vehicle_key` (canonical, lower-cased).
  - `h_recordtype` becomes `record_type`, and `h_recordnumber` becomes `record_number`.
  - `h_timestamp` (UTC datetime) becomes `timestamp` (UTC epoch milliseconds).
  - `h_expires` (UTC datetime) becomes `expires_at` (UTC epoch milliseconds). `lifetime` is `h_expires` minus `h_timestamp`.
  - `h_data` becomes `data`.
  - `owner` is used only to find the vehicle (the same rule as for `ovms_cars`); it is not stored, because vehicle ids are globally unique. `id` is generated.
- **Unknown vehicle.** A row whose vehicle is not in the new store (not imported, skipped or not the first owner of that id) is skipped.
- **Rows older than the vehicle** (section 31, N2 B). `--history-only` accepts a row only when its timestamp is at or after the store vehicle's `created_at`. An older row is skipped, counted as `skipped_before_vehicle` and listed with the reason word `before_vehicle`. Because the full run sets `created_at` to the vehicle's oldest Perl history row (above), every row of an imported vehicle passes, and a vehicle id that was deleted and registered again by someone else after the cutover takes no old rows. The full run with `--history` writes every row, as the floor is by construction not later than the oldest row.
- **Expired.** A row whose `h_expires` is already past is skipped.
- **Location** (section 33.6). A row whose `h_recordtype` is `L` is skipped and counted as `skipped_location`, because the server keeps no location history. Other types are not affected.
- **Limits.** The history limits of section 7.5 apply: a lifetime above `history.max_lifetime_days` is clamped (so `expires_at` is `timestamp` plus the clamped lifetime, and a row that is then expired is skipped), and `history.max_rows_per_vehicle` is applied through the sweep.
- **Idempotent.** A row is skipped when a row with the same `vehicle_key`, `record_type`, `record_number` and `timestamp` already exists. The new table has no unique key on these four columns (`id` is its only key; `history_lookup` is a plain index on `vehicle_key, record_type, timestamp`), so the importer looks the row up before each insert. In full mode this is safe because the server is stopped. In `--history-only` mode the running server can write between the look-up and the insert, and the insert would then replace its row. The one record type whose key both servers share in practice is `*-OVM-Utilisation`, stamped at midnight UTC, so that mode skips the current day's counters (next rule). A unique index on the four columns would be needed to enforce the rule in the database; none is added.
- **Traffic counters of the current day** (owner, 2027-01-01). `--history-only` skips a `*-OVM-Utilisation` row of the UTC day on which the run started, or later, and counts it as `skipped_utilisation`; the skip list does not name it. The running server adds to that day's row itself (section 7.5). The old server's share of the traffic of the switch day is therefore not in the totals. The full run with `--history` imports these rows, because the server is stopped.

- **API key limit and token cleanup** (owner, 2026-12-19). `import-perl` does not apply `limits.api_keys_per_user` (section 14): an imported user above the limit keeps every imported token. The cleanup of old tokens is done before the import and not by the server: it keeps the newest 5 tokens per user, application and purpose. The Perl-data cleanup (`tools/ovms-cleanup.sh`) runs on a scratch copy restored from the fresh dump, never on the live Perl database (owner, 2026-12-20), so the original data stays untouched for rollback; `import-perl` reads the cleaned copy.
- **Not imported.**
  - History rows (`ovms_historicalmessages`) unless `--history` is given. The table is still read once for the oldest timestamp of each vehicle (section 31, N2 B).
  - `ovms_autoprovision` (auto-provisioning is dropped, section 2).
  - Vehicle columns `userpass`, `cryptscheme`, `v_server`, `couponcode`. (`v_ptoken` and `telephone` are imported, above and in the `ovms_cars` row.)
  - Groups: Perl keeps them in memory only, so no table exists (`ApiV2.pm:42-43`).
- **Perl vehicle ids are trimmed** (owner, 2026-12-18). MariaDB compares text with PAD SPACE, so Perl matched the module's id to a row whose `vehicleid` had a leading or trailing space. The importer does the same: it trims leading and trailing whitespace of a Perl vehicle id before it applies the rule of section 9.1, and imports the vehicle under the trimmed id. The report line says `vehicle_id_trimmed` and quotes the old id (escaped, as below) and the new one. A trimmed id that equals the id of a clean row (or of another trimmed row) is not imported: the row with whitespace is skipped as `vehicle_id_collision`, and the report names the id it collides with. The push, records, state and history joins of that vehicle use the trimmed id, so its rows follow it. A trimmed id that still breaks the rule is `invalid_vehicle_id`. This applies only to the import: a new id (`vehicles.create`, MP, MQTT, HTTP) keeps the strict rule of section 9.1, and whitespace is refused.
- **Vehicle ids are checked first** (SEC0-4). In every phase (records, push, history) the vehicle id of a row is trimmed and then checked against the rule of section 9.1 before anything else, and a bad row is skipped with `invalid_vehicle_id`; the run still exits 0. A lookup of an id that breaks the rule answers "not found", never an error.
- **Output.** It prints, to STDOUT, one line per entity (`users`, `vehicles`, `tokens`, `push`, `records`) with `created`, `kept` and `skipped`, and, with `--history`, a `history` line with `imported`, `skipped_expired`, `skipped_existing`, `skipped_unknown_vehicle`, `skipped_before_vehicle`, `skipped_location` and `skipped_utilisation`, and a list of the skips and conflicts: the entity, the username or vehicle id, and the reason (`deleted`, `invalid_username`, `invalid_vehicle_id`, `server_vehicle`, `password_empty`, `owner_skipped`, `vehicle_id_taken`, `username_taken`, `email_taken`, `token_owner_differs`, `vehicle_missing`, `hash_unsupported`, `email_invalid`, `inactive`, `invalid_row`, `permit_unknown`, `phone_invalid`, `vehicle_id_trimmed`, `vehicle_id_collision`; for history rows also `before_vehicle`, counter `skipped_before_vehicle`, and `location`, counter `skipped_location`). Perl names (usernames, vehicle ids, names) are printed escaped: control characters and non-printable bytes as `\xNN`, so the report is one line per skip and cannot inject terminal escapes. It never prints a password, hash, token or secret.
- **Dry run.** `--dry-run` reads both databases, writes nothing and prints the same counts.
- **Exit code.** `0` when the run finished, even with skips. `1` on an error (connection, a missing table or column, a store error). `2` for a usage error. Checks run before the first write.
- **Conflicts** are reported and nothing is merged. Perl allows the same `vehicleid` for two owners; the first is kept (the one with the lowest Perl numeric `owner` id) and the second is reported as `vehicle_id_taken`. The report line names both owners, the kept one and the skipped one (owner-confirmed, 2026-12-16; section 9.1).

## 19. Implementation stages

Briefs are in `~/Documents/Hermes-OVMS/plan/stage-N/`. Opus orchestrates, Sonnet reviews and `x-ai/grok-4.7` codes, all through Nous Portal (Hermes). Each stage follows the same loop:

1. Opus plans.
2. `x-ai/grok-4.7` (reasoning high) implements.
3. Opus verifies with real builds and tests.
4. Sonnet reviews.
5. `x-ai/grok-4.7` fixes.

The loop repeats until the work is clean. Progress is recorded below, with a date and a one-line result for each step. Stage 0 is preparation and is not counted among the 3–4 implementation stages.

| Stage | Scope | Visible result |
| :-- | :-- | :-- |
| **0. Contracts (prep)** | The five contracts in section 17, `scripts/api-docs.sh`, `ovms-server-x.sample.toml`, `tools/dev-cert.sh`, `.gitignore` for `config/`, `tools/` label generator | Browsable HTML API docs; owner sign-off |
| **1. Core, web, MP** | New workspace. Config, reload, logging and limits. CoreStore and HistoryStore on SQLite and MySQL. LiveStore, hub and registry cache. Passwords, sessions, JWT and API keys. v2 REST and WS subscriptions. UI shell, sign-in, vehicle list, and the Status, Metrics and Apps tabs. The MP adapter complete: modules, `MP-A 0`, `MP-A 1`, `/apiv2`, `MP-B`, commands between MP apps and MP modules, `p` stored, `P` relayed, `H`/`h` stored, groups. The demo car | Sign in and watch the demo car live in the browser. Android, iOS and OVMS-X work over MP |
| **2. MQTT and commands** | rmqtt spike and vendored patch. MQTT adapter (auth, access rules, RetainStorage, ingest, projection, presence, server `active`, `/mqtt` over WebSocket). Command router across every interface, with the translation table. Shell tab. Notifications | A v3 module alongside MP apps (Home Assistant is not in scope, owner 2026-12-13; user-level topics for it stay allowed by the access rules). Commands reach either uplink |
| **3. Accounts, v1, push** | Registration and verification, password reset, TOTP, passkeys, OIDC. HTTP v1 complete. Push. Admin screens. The Notify and History tabs | The full account lifecycle. Legacy scripts and phone pushes work |
| **4. Hardening** | MySQL parity in CI, fuzzing (removed 2026-12-17), a load test at 10,000 connections, a Sonnet security re-review, deployment docs and packaging. Contracts written first (section 25): full user deletion, `me.sessions.*`, recent re-authentication, the real counters, the `$S$` import contract and `import-perl` | Release candidate |
| **5. Grants and support** | Account flags (section 9.1). Vehicle access grants, the access log and their operations, the Access tab and the grantee view (section 8.4). Cargo features `forum` and `support`, and the CI matrix (section 26.1). `ovms-discuss` core: threads, posts, Markdown, follows and mail, attachments (section 26). Support tickets with the grant panel and the ticket activity (section 26.5), as React pages of the site frame over the `support.*` operations (sections 15.1, 26.3), with `discuss.preview`, `files.create` and `files.get`. The site frame of section 15.1 (menu, landing pages, the Forum and Support places). CAPTCHA and StopForumSpam (section 9.1). `[http] ui_path` (section 15), and a check of `X-Forwarded-Proto` behind a proxy (already built, SB-8). Every `discuss_*` table, including the forum-only ones, with the `reviewed_by` and `reviewed_at` columns and the index on (`thread_id`, `id`), is created in the migrations. The read-marker rules of section 26.6 for tickets. The split layout of the support pages (section 26.10). There is no username mapping in this stage: `import-perl` imports names as they are (decision 18, section 25) | An owner opens a ticket, attaches a log, grants the assigned engineer access for 48 hours, and watches what the engineer does |
| **6. Forum, website and cutover** | Forum pages, categories, moderation and search are built in stage 5 (sections 26.12, 26.13). Stage 6 adds, in section 26.14: edit and delete of forum and ticket posts with revisions and soft delete; category follow, category mail (immediate, digest or off) and the Following page; RSS 2.0 feeds, `/sitemap.xml` and `/robots.txt`; server-side rendering of the public forum pages; and notification history in the history store. It also adds the header count and the split layout on the forum pages (sections 26.6, 26.10). The mail checklist runs once at the end-of-stage checkpoint on dev with the owner's mailbox (section 29, decision 10), and the production release plan is written after the features (decision 12). `import-drupal-forum` (section 26.11). The text and images of the five landing pages in the site frame (sections 15.1, 27.1). The remaining `forum.*` operations of section 26.14. Apache configuration (forward everything except `/firmware/` and `/plugins/`), certificates and redirects, tested on a staging host with a copy of the Drupal database (sections 27.2 to 27.5). A load check through Apache. The cutover runbook, in this import order: `import-perl` (full mode, with the server stopped: owners and cars), then the history and the forum, which run while production is live (`import-perl --history-only`, `import-drupal-forum --live`, section 26.14), then the web UI at `/` | www.openvehicles.com runs without Drupal |
| **9. MCP endpoint** | `POST /api/v2/mcp` in the server binary, the `[mcp]` config section, named tools over the existing operations, the `.well-known` probe answers, the contract entry `mcp.post` and the owner guide `docs/user/mcp.md` (section 32). Branch `mcp`; `main` stays the cutover candidate until the owner asks for the merge | An AI client with an API key lists the vehicle's metrics and, with `command`, starts a charge on the demo module |

Stages 5 and 6 are planned in `~/Documents/Hermes-OVMS/plan/stage-5/`: BRIEF.md, PROMPT.md, run-coder.sh and gate.sh are prepared before the start. The coder is GLM 5.3 Flash (cursor-agent `glm-5p3-flash-high`). After two failures in one round, that round alone falls back to `x-ai/grok-4.7` on Nous Portal. The biggest server rounds (grant authorization, CAPTCHA and StopForumSpam, the attachment pipeline) run on `x-ai/grok-4.7` from the start (owner, 2026-12-17).

**Progress**

- 2026-12-12: contracts, `scripts/api-docs.sh`, sample config, dev-cert and label tools done; four Sonnet reviews closed (no open Blocker or Major); SPEC rev 4 accepted. HTML docs await owner sign-off.
- 2026-12-13: Stage 1 done on branch `next`: rmqtt spike passed; workspace, storage (SQLite, MariaDB 13.1), auth, HTTP v2 REST and WS, MP adapter, demo car, web UI and CI built over 12 rounds; 178 Rust and 16 web tests pass; Perl demo clients and scripted Android, iOS and OVMS-X flows work; six Sonnet reviews closed with no open Blocker or Major. Corrections and questions went to the owner (`plan/stage-1/owner-corrections.md`).
- 2026-12-13: Owner decisions applied; SPEC is revision 5 (section 23). Code and contract changes that follow from it are in rounds 13 and 14.
- 2026-12-14: Stage 2 done on branch `next`: vendored rmqtt 0.24 patch; MQTT adapter (TCP, TLS, `/mqtt` WebSocket; auth, access rules including owner decision O-1 case variants; retained store, ingest, projection, presence, server active); one command router across MP, MQTT, REST and WS with the translation table; Shell tab and uplink display; notifications end to end; every section 14 MQTT limit tested; CI covers MQTT; 394 Rust and 60 web tests pass, e2e gate 98 checks; four Sonnet reviews closed with no open Blocker or Major.
- 2026-12-17: Owner instruction: make the server functionally equivalent to the Perl server. Three parity reviews (`plan/stage-4/parity-{a,b,c}.md`) found the gaps. Section 25 decision 18 states the rules; sections 2, 4, 7, 8, 9, 10, 11, 12, 14, 15 and 18 and the contracts carry them. One question stays with the owner.
- 2026-12-18: Stage 4 decisions applied; SPEC is revision 6 (section 25, decisions 1-22: contracts and limits 1-16, device checkpoint and Perl parity 17-18, UI data, browser connections and sessions 19-21, first-user walkthrough 22; on 2026-12-18 the owner confirmed its first rule and left its second open). The load numbers below were measured on this revision.
- 2026-12-18: Stage 4 (hardening and release candidate): final head `af167ea`. `tools/ci-local.sh` full replay on a clean worktree: 20 steps passed, 0 failed, 0 skipped. cargo test: 79 suites, 751 passed, 0 failed, 9 ignored. Web: 63 files, 461 tests. e2e: 127 passed, 0 failed, 1 skipped (passkey browser ceremony) on SQLite and on MariaDB; the log gate passes on both. cargo audit: 0 vulnerabilities in 604 crates (documented ignores). Golden: v1 bodies match Perl apart from the documented deltas. Load (after the history-writer fix, build `08f4c3c`): MariaDB 30-minute soak with 10,000 clients dropped 0 history records, 0 deadlocks, RSS +3.3 % (peak 839 MB), CPU average 54 %, MP app p50/p99 252/258 ms; SQLite 30-minute soak dropped 0, RSS +5.0 %. Earlier, on `1fa305e`: cold start of 10,000 clients in 50 s; restart storm 95 % back in 11.1 s and 100 % in 13.1 s; WebSocket p50/p99 2/8 ms, v1 0/7 ms. The first-user walkthrough on a fresh tarball, with the sample config and the unmodified Perl demo clients, passed after rounds W12-W15 and A16 (decision 22).
- 2026-12-18: Stage 5 planned; SPEC is revision 7. The rules of the planning spec SPEC-support-forum.md with its owner decisions of 2026-12-16 and 2026-12-17 are in sections 8.4, 9, 10, 12 to 15, 17, 18, 26 and 27; the decisions are listed in section 28. The sample config hunk for the new keys is held back as a diff until stage 5 round A1. Stage 5 has not started.
- 2026-12-19: Stage 5 decisions and review fixes applied; SPEC is revision 8 (doc round d4). The owner decisions of 2026-12-18, the rules for the behaviour that the stage 5 review found with no rule, and the website without news articles are in sections 8.4, 9.1, 11, 14, 16, 18, 26, 27 and 28.
- 2026-12-20: Stage 6 decisions applied; SPEC is revision 9 (doc round d1). The owner answered the twelve questions of the stage 6 planning, all as recommended, and the rules are in section 26.14 and the decisions in section 29. The sections 4, 7.3, 7.5, 8.4, 10, 12, 14, 15.1, 17, 26 and 27 are changed where they disagreed. The contracts carry the new operations, and the sample config hunk for the new keys is held back as a diff until the code round that reads them.
- 2026-12-20: Fix wave decisions applied; SPEC is revision 10 (doc round d2). Live (online) imports of the history and the forum, `forum.following.count`, `[forum] notice`, `can.delete_thread`, no legacy `/support/…` redirect, the Perl cleanup on a scratch copy, MariaDB for both production stores and `[support] module_summary_timeout_s` are in sections 8.4, 12, 18, 26.6, 26.11, 26.14 and 27.3.
- 2026-12-19: Owner decision on the site frame (section 28, decision 26), written contract-first as an amendment of revision 8. The web UI is the whole website (section 15.1). The forum and support are React pages over `forum.*`, `support.*`, `discuss.preview` and `files.*` operations, in `http-v2.openapi.yaml` (sections 8.4, 26.3, 26.10). The Zola site and the `/app/` path are dropped (section 27).

## 20. Check against the reference code during implementation

- **MP**, against `ApiV2.pm` and the Android/iOS trees: the exact `MP-S 0` and `MP-S 1` lines; ping and ack; the login order and `T` handling; routing of the multi-line command codes 1 and 3; and the app command timeouts (`ApiTask.kt`, `ovmsAppDelegate.m`).
- **Firmware**: `p` registration; the `h` acknowledgement; the MQTT protocol level and clean-session flag Mongoose sends; the `notify/data` QoS 2 flow; and the command translation table against `v2.cpp:449-808`.
- **HTTP v1**: each route against a captured fixture from `ApiHttpCore.pm`.
- **rmqtt**:
  - whether `forwards` calls `set` from a system `From`;
  - how retained messages are cleared;
  - topic-alias limits;
  - that ACL hooks run before routing and `set`;
  - client-ID namespacing.

## 21. Owner decisions on review 1 (2026-11-29)

1. `MP-A 1` and v1 query-string passwords are accepted on plaintext transports by default. `v2.allow_password_on_plaintext` can switch the MP case off.
2. `GET /api/token` masks tokens. Tokens are stored as SHA-256 only.
3. The push hub and edge are kept, with the section 8.5 rules.
4. MQTT over WebSocket (`/mqtt`) is offered now, in stage 2.
5. The default caps are 10 vehicles per user and 5,000,000 live entries. (The vehicle cap is reversed 2026-12-17: Perl had none; the default is 0, no limit; section 25 decision 18.)
6. MP groups are global, as in Perl.
7. The additional libraries in decision 6 are confirmed.

## 22. Owner decisions on stage 0 (2026-12-12)

The owner accepted all 19 recommendations in `~/Documents/Hermes-OVMS/plan/stage-0/QUESTIONS.md`. Each is stated as a rule in the section it affects.

## 23. Stage 1 corrections (revision 5, 2026-12-13)

The owner accepted the recommendations in `~/Documents/Hermes-OVMS/plan/stage-1/owner-corrections.md` (decisions in `owner-decisions.md`). Each is stated as a rule in the section it affects. The decisions that are not obvious from those rules:

1. API-key permissions are independent, and only an admin can create a key with `admin` or `push` (section 8.5).
2. The JWT revocation set is kept (section 9.2).
3. Email stays non-unique and the WebAuthn handle is derived later (stage 3).
4. Module output is stored raw (section 7.4).
5. Groups stay global (section 8.1).
6. The command timeout stays at 30 s (section 7.4).
7. The session cookie's `Secure` flag follows the listener's TLS.

## 24. Stage 2 owner decisions (2026-12-13)

1. **O-1, MQTT case variants.** When a session's topic (publish, subscribe filter, or will) differs from the principal's canonical username, or from one of the principal's own vehicle ids, only in ASCII case, the server treats it as the canonical spelling (accept and rewrite). Everything else is refused as before. Data uses the canonical tree; deliveries to the session use the spelling it subscribed with (section 8.2).
2. **MQTT app answers** (owner confirmed 2026-12-14). The server answers an MQTT app command with `ERROR: vehicle offline`, `ERROR: forbidden`, `ERROR: rate limited`, `ERROR: queue full` or `ERROR: expired` (section 7.4).
3. **`command` permission for MQTT commands** (owner confirmed 2026-12-14). An API key with `mqtt` permission may log in, but commanding over MQTT also needs `command`, as on REST and MP. Account-password sessions are unaffected (section 8.2).
4. **MQTT module result mapping** (owner confirmed 2026-12-14). For a code command, a response beginning `Error:` is result `1` (`failed`), otherwise `0`. Text commands always complete with result `0` (section 7.4).
5. **MQTT delivery queue** (owner accepted 2026-12-14). Each session has an 8 MiB delivery queue; the oldest QoS 0 messages are dropped until a new one fits, and one message above the cap is not queued (section 14).
6. **App peers per vehicle** (owner accepted 2026-12-14). At most 32 MQTT `client/<cid>/active` peers per vehicle (section 14).
7. **`/mqtt` message size** (owner accepted 2026-12-14). A WebSocket message may be one MQTT packet (256 KiB) plus 64 bytes of framing slack (section 14).
8. **Notification text** (owner accepted 2026-12-14). Text is limited to 4000 characters (section 7.3).
9. **MP notification topic** (owner accepted 2026-12-14). The server publishes an MP module's notification on `notify/<type>/-`, also used for an invalid subtype segment (section 7.3).
10. **Client IDs** (owner accepted 2026-12-14). Client IDs other than vehicle ids are first-come across users, not namespaced (section 8.2).
11. **rmqtt vendoring** (owner accepted 2026-12-14). Patched rmqtt 0.24.0 and rmqtt-net 0.5.0 are vendored in `third_party/` with `[patch.crates-io]`; the upstream PR is deferred (section 8.2).
12. **MSRV 1.94 and rmqtt advisories** (owner accepted 2026-12-14). Sections 14 and 18.
13. **Home Assistant** is not in stage 2 scope (owner, 2026-12-13; section 19).
14. **Retained bytes per user** (owner 2026-12-14). Retained bytes per user outside `metric/` are capped at 8 MiB (`[limits] retained_bytes_per_user`); a publish over the budget is forwarded but not retained, and logged once (section 14).
15. **Delivery queue overflow** (owner 2026-12-14). When only QoS 1/2 messages remain over the cap, the subscriber is disconnected (MQTT 5 reason 0x97; MQTT 3 connection closed) instead of losing them silently (section 14).
16. **Command redaction** (owner 2026-12-14). Redaction keeps the command as typed and hides only the secret value. Abbreviations are matched because commands are added dynamically (section 7.4).
17. **Unique email** (owner 2026-12-14, stage 3; supersedes item 3 of section 23). `users.email` is unique without regard to case; addresses are stored lower-cased, with a unique index on the stored value, and `NULL` stays allowed (section 10). A duplicate answers `409` `email_taken`.
18. **Account email lifecycle** (orchestrator decisions, stage 3; pending owner confirmation). An email change takes effect only after the new address confirms a link (`auth.verifyEmail`) and needs the current password. `auth.resendVerification` re-sends the verification email with the same response for any identifier. Password-reset mail goes only to a verified address of an enabled account, and a successful reset marks the email verified. Unverified accounts are purged after 7 days (section 9.1).
19. **Review-2 account decisions** (orchestrator decisions, stage 3; pending owner confirmation). An OIDC profile with a verified email links only to an account whose own address is verified; an unverified or disabled match is refused (section 9.2). The 7-day purge covers only self-registered, still-unverified, non-admin accounts with an email that own no vehicle, and runs through the registry (section 9.1). `auth.passkey.options` is always a discoverable ceremony and ignores `username`. The unauthenticated ceremony starts `auth.passkey.options` and `auth.oidc.start` have a per-address request budget (`429` `rate_limited`). An account with no password cannot change its email (`403`; set a password first). A failed OIDC callback redirects to `return_to` or `/` with an `oidc_error` query parameter instead of a problem document.
20. **Review-3 decisions** (orchestrator decisions, stage 3; pending owner confirmation). An account with no password hash cannot set its first password through `me.password.set` (`403`); it uses password reset, or an admin sets one (section 9.1). The push delivery queue is 10,000 in total, refuses new work when full, logs one rate-limited WARN and counts `push_dropped`; transient failures retry twice at 250 ms (section 11). `vehicle.notify.send` is limited to 20 /min per vehicle (section 14); confirming a mail address before first delivery was decided on 2026-12-17 (section 25 decision 21). A v1 `ovmsapisession` cookie never authenticates v2 (sections 8.3, 9.1).

## 25. Stage 4 contract decisions (2026-12-15)

Orchestrator decisions, written before the code and confirmed by the owner on 2026-12-16 (decisions 2 and 6 as amended below; decision 14 is new). Each is stated as a rule in the section named.

1. **One account removal.** `user.delete` and the new self delete `me.delete` share one cascade through the registry, including history rows and every live session (section 9.1). `me.delete` needs a recent re-authentication.
2. **Import contract.** Only `$S$` hashes are accepted; any other form is skipped and reported as `hash_unsupported`. A `$S$` hash is replaced on first success on every interface (section 9.1). There is no Argon2id import and no Argon2id bound (owner, 2026-12-16).
3. **Real counters.** `records_dropped` and `entries_refused` count at the sites named in section 7.1.
4. **Sign-in sessions.** `me.sessions.list` and `me.sessions.delete`, with cookie sessions and refresh-token families as the only sessions (section 9.2).
5. **Recent re-authentication.** `auth_time`, a 10-minute window, `auth.reauth`, and `403` `reauth_required` (sections 9.2 and 14).
6. **`import-perl`.** A one-shot command, not an API (section 18). History is imported only with the opt-in flag `--history`; the default is no history (owner, 2026-12-16).
7. **Imported vehicle passwords.** `import-perl` keeps `carpass` as it is, at any length, so imported modules authenticate with their Perl passwords. Only an empty `carpass` is skipped (`password_empty`). The 8-character minimum applies to passwords the server generates or a user sets (sections 9.1 and 18).
8. **`vehicle.delete` removes history.** It deletes the vehicle's history rows, with the same rule and the same failure handling as the user cascade (sections 7.5 and 9.1).

**Orchestrator decisions after Review 1 (2026-12-16).** Written before the fix round, confirmed by the owner on 2026-12-16.

9. **Store pool size.** `core_db.max_connections` and `history.max_connections`: 8 for sqlite, 32 for mysql, reload-refused, logged at startup (sections 12, 14).
10. **Hashing queue.** Default waiters 1024. Concurrent identical device logins share one check. Argon2 memory is allocated once per permit and reused (section 9.2).
11. **`H` history writes.** One bounded queue (`history.queue_records`, default 8192), up to eight writer tasks, batches of up to 50 rows written as one multi-row INSERT in sorted key order. A full queue drops the record, counts `records_dropped` and logs one rate-limited WARN. At shutdown a drain of `history.drain_seconds` (default 30) counts and logs what it cannot write. `h` stays inline (sections 7.1, 7.5, 12).
12. **Registry-only login lookups.** Logins read users and vehicles from the registry. The store is read only for the Argon2 hash on a cache miss. The sealed vehicle password is in the registry (section 6).
13. **Fuzzing.** Removed 2026-12-17 (owner); see section 14.

14. **History limits** (owner, 2026-12-16). `history.max_lifetime_days` (default 365, `0` = no clamp) and `history.max_rows_per_vehicle` (default 1000000, `0` = no cap), both reloadable. They apply to MP `H`/`h`, MQTT aged records and imported history (sections 7.5, 12, 14).
15. **Review 2 rules** (orchestrator, stage 4, after Review 2, 2026-12-16). Section 18: one bad Perl row never stops `import-perl` and is skipped as `invalid_row` with the field name, exit 1 only for connection, missing table or column, and non-row store errors; `active = 0` rows are skipped as `inactive`; Perl names in the report are escaped as `\xNN`. A `permit` word that section 9.2 does not map is dropped and reported as `permit_unknown`. Section 9.1: the `$S$` replacement covers HTTP v1, writes only the password hash column by compare-and-set, and never fails the login. Section 9.2: `auth.reauth` with a passkey needs the caller's own passkey (else `401`, `auth_time` unchanged), the web prompt offers the passkey, and a cookie WebSocket sees a new `auth_time` at once. Section 7.1: an oversize retained publish counts in `entries_refused`.

16. **Security review rules** (orchestrator, stage 4, after the three security reviews, 2026-12-16). One rule per finding, stated in the section named.

    - **SA-1** (sections 9.2, 14). The failed-login throttle is keyed by (account, source address) only, IPv4 /32 and IPv6 /64, for every interface. There is no account-wide block. The budgets stay: 5 failures a minute per (account, source), 10 per minute per source. Banning a source is fail2ban's job (section 13).
    - **SA-2** (section 8.1). On the MP port, an HTTP request that is not a valid `/apiv2` upgrade gets one error answer and the connection is closed. The 15 s first-line deadline covers the whole pre-upgrade exchange.
    - **SA-3** (section 14). `limits.pre_auth_per_source` (default 16; IPv4 /32, IPv6 /64) caps pre-authentication connections per source, next to the per-listener cap of 512. A connection over it is closed at once. Hot-reload.
    - **SB-1** (section 9.2). An inline `current_password` (`me.password.set`, `me.update`) counts against the login throttle of that account and source. A throttled account answers `429` even for the right password. An account with TOTP must send a valid `totp` code too, else `401` `totp_required`.
    - **SB-2** (sections 9.2, 8.3). A password change, a password reset and revoking all sessions (logout everywhere) revoke the account's v1 tokens and v1 sessions, as they do v2 sessions.
    - **SB-3** (section 9.2). `me.totp.setup`, `me.totp.confirm` and `me.passkeys.create` need recent re-authentication. The list is now nine operations: `me.password.set`, email change through `me.update`, `me.totp.setup`, `me.totp.confirm`, `me.passkeys.create`, `me.passkeys.delete`, `me.identities.delete`, `me.keys.create` and `me.delete`.
    - **SB-4** (section 9.2). Access tokens carry the user id. A token whose user id no longer exists, or whose name now belongs to another id, is `401`.
    - **SB-5** (section 9.2). `auth.logout` with a Bearer token revokes the token's refresh family and its `sid`. Refresh-token reuse detection revokes the family's `sid`, so its access tokens stop at once.
    - **SB-6** (sections 9.1, 9.2). An OIDC profile links only to an account whose address was proven by a verification mail or set by an admin. With `email_verification = off` there is no linking by email.
    - **SB-7** (section 9.2). A disabled account answers like a wrong password (`401`, same body) unless the password is right; only then `403` `account_disabled`.
    - **SB-8** (sections 9.2, 14). The session cookie has `Secure` when `http.public_url` is `https` or the request came over TLS (directly, or via a trusted proxy's `X-Forwarded-Proto: https`). HSTS (`max-age=31536000`) goes on TLS responses and when `public_url` is `https`. The v1 cookie gets `Path=/` and the same `Secure` rule.
    - **SC-4** (section 9.2). A missing `data.key` with sealed rows in the store stops the start with one ERROR naming the file. A new key is made only for an empty store.
    - **SC-7** (section 12). One WARN per key, at startup and reload, for `trusted_proxies` or `exempt_cidrs` with a `/0`, SMTP `none` with a username, and a plain HTTP listener on a non-loopback address. They are in the e2e expected-WARN list.
    - **SC-10** (sections 11, 12). `mail.max_per_minute` (default 60) is a global mail rate. Account mail has its own bounded queue (256 jobs, beside 256 for notifications), so notification mail never evicts it.

17. **Vehicle passwords (owner, device checkpoint 2026-12-17).** A user could not connect a vehicle: the password was random, could not be chosen, and an admin could not see it (a Blocker). Rules:
    - `vehicles.create` accepts an optional `password`. A password that a person sets is 1 to 255 printable ASCII characters (0x21-0x7E, no spaces), else `400` `validation` with pointer `/password`. Without it the server generates one. The answer of `vehicles.create` always includes `vehicle_password` once, whoever the owner is (sections 9.1, 8.4).
    - New op `vehicle.password.set` (`PUT /api/v2/vehicles/{vehicle_id}/password`, body `{password}`, WS method of the same name, answers `204`). It replaces the password, closes the vehicle's MP and MQTT module sessions like `vehicle.password.regenerate`, is audited, shares the rate limit of regenerate, and needs recent re-authentication. The re-authentication list is now ten operations (section 9.2); the list of nine in SB-3 is superseded.
    - `vehicle.password.reveal` and `vehicle.password.regenerate` are allowed for the vehicle's owner or an admin (was owner only). The audit line names who. An API key needs `vehicle`, and for an admin acting on another user's vehicle also `admin`.
    - A vehicle other than `DEMO` is never owned by `democar.owner`: `vehicles.create` and `vehicle.update` answer `409` `owner_reserved` (section 16).
    - Web UI (section 15): the vehicle page shows Show password, Set password and Regenerate to the owner and admins; the admin vehicles page can change a vehicle's owner; the password is shown once after a vehicle is created.


18. **Perl parity (owner 2026-12-17).** The owner's instruction of 2026-12-17 08:00 is that the new server is functionally equivalent to the Perl server. Three parity reviews (`~/Documents/Hermes-OVMS/plan/stage-4/parity-a.md`, `parity-b.md`, `parity-c.md`) list the gaps with Perl file and line evidence. Each rule below was checked against the Perl tree. Each is stated in the section named, and the SPEC text it reverses says "reversed 2026-12-17: Perl parity".

    **Decided rules**

    - **G-PERSIST, G-STATE** (sections 2, 4, 7.1, 7.6, 10, 18). The last record of each type per vehicle, with the per-vehicle `ptoken` and `last_update` that Perl kept in `ovms_carmessages` and `ovms_cars`, is persisted in the CoreStore (`vehicle_records`) and loaded at start, so apps, HTTP v1 `/api/status` and the rest show the last known car after a restart or a long sleep. It is written behind: dirty rows every `metrics.persist_interval_seconds` (default 10), at once when the module drops, and at shutdown. Perl wrote every message at once; the bound is a loss of at most 10 s of changes (and 5 minutes of time-only refreshes) on a crash. Kept until the vehicle is deleted, as in Perl. `forget_after` no longer removes it. `import-perl` imports `ovms_carmessages`.
    - **G-UNITS** (sections 7.1, 8.3). Records are rendered in the module's units (`S` field 1, `K` or `M`), as Perl relayed them. MQTT and HTTP v2 stay native km.
    - **G-PARANOID** (sections 8.1, 8.3). `ET` and `EM` are stored and relayed to apps unread, with the rules of `ApiV2.pm:984-1016`. The server never decrypts. v1 answers `502` for a paranoid record and `/api/protocol` carries the real `m_paranoid` and `m_ptoken`.
    - **G-USERNAME, G-NAME, G10** (sections 9.1, 7.1, 18). A username is whatever Drupal 7 `user_validate_name` accepts (1 to 60 characters; ASCII letters, digits, space, `@ + _ . ' -`; non-ASCII except the listed ranges; no leading, trailing or double space). A vehicle id is what Perl could carry on every wire: 1 to 32 characters, no whitespace, `,`, `/`, `+`, `#` or control character, and not `*`. `import-perl` no longer skips a Drupal-valid name. In an MQTT topic `+` is written `%2B`; in a v1 query a literal `+` is `%2B`; a REST path is percent-encoded.
    - **G-UNSOLICITED** (section 7.4). A `c` reply with no waiting command goes to every app and batch session of the vehicle. This also delivers late replies after the 30 s timeout (G-CMDTIMEOUT stays at 30 s).
    - **G-LOGHIST** (section 7.5). `history.log_records_seconds` (default 86400, the Perl default conf) writes every module record as a history row (type = code, number 0). `C32,D` reads it. History rows are unique on (vehicle, type, number, second) and upsert, as in Perl.
    - **G-VECE** (section 7.3). `PE` texts are expanded from the Perl `vece/*.vece` files, shipped in `vece/` and embedded. Format: INI, `[TYPE]` then `code=text`, `%d` takes the data, prefix fallback by dropping the last character of the type.
    - **G-FCMTIME** (section 11). The FCM `time` field is `yyyy-MM-dd HH:mm:ss` in UTC.
    - **G-UTIL** (section 7.5). The server writes the `*-OVM-Utilisation` rows as Perl did: bytes per vehicle and client type, flushed every minute, records 0 to 3, one row per UTC day, add on duplicate. Perl's expiry (the next UTC midnight) is kept, which is an open question below.
    - **Parity-b minor items** (sections 7.3, 7.4, 7.5, 8.1, 11, 14). **G-KEEPALIVE:** TCP keep-alive 240 s, 240 s, 9 probes on MP and MQTT sockets. **G-AUTHALERT:** the auth-failure and success alerts carry the module's IP, `Vehicle authentication failed (<ip>)`. **G-C32CAP:** `C32` returns up to 10,000 rows. **G-PUSHTYPE:** an unknown push type keeps its registration. **G-NOTIFYRATE:** module notifications are never rate-limited; only `vehicle.notify.send` is. **G-HACK:** `h` is acknowledged even when the record is too short to store.
    - **HTTP v1** (sections 8.3, `http-v1.openapi.yaml`). **G-LEAK:** a call authenticated by parameters reuses one app peer per (user, vehicle), a 10 s sweep releases expired cookie sessions and their peers, and an idle parameter peer ends after `http.v1_session_seconds`. **G-MULTI:** `POST /api/token` reads `multipart/form-data`. A non-admin may mint any `permit` text, as Perl allowed; effective permissions stay limited by the owner's rights (**G-PERMIT**). A token whose permit is empty or `none` is refused with `401` (**G-NONE**). A vehicle with no record answers `{}` (**G-STATUS**). The historical summary counts are numbers, `distinctrecs` counts distinct record numbers, `since` filters rows, and `totalsize` follows Perl's formula (**G-HIST**).
    - **G5** (sections 7.1, 9.1, 12). `limits.vehicles_per_user` defaults to 0, no limit. This reverses section 21 item 5.
    - **Web UI** (section 15; gaps G1, G2, G3, G4, G7). Every user can register a vehicle. The Vehicle tab renames and deletes (the confirm says that the history goes too). The vehicle list shows the name and sorts. The Connect a module panel shows the MP host and ports (TCP and TLS), the vehicle id, a Show password button and the MQTT details. `api.get` returns the host and ports for it.

    **Not changed** (approved deltas that stay, none breaks a client): the 15 s first-line wait, the client-token length and replay rule, 250 ms record batching, prepared `P` text to MP apps, `c<code>,1` at once when no module is online, the 30 s command timeout, one command at a time per MP module, the token-only masking of `GET /api/token`, `$S$`-only import, the group rules of section 8.1 and the push credentials (`.p8` and a service account, not the Perl `.pem` and API key).

    **Owner answers of 2026-12-17 (decided, not open)**

    - **AP-C auto-provisioning (G-AP, G12).** Never used. It stays dropped: `AP-C` closes the connection, `ovms_autoprovision` is not imported.
    - **Drupal after cut-over (G-DRUPAL).** The Drupal site is retired at cut-over. `import-perl` is the one-time import. There is no sync and no `--update`.
    - **Passwords (G-PLAIN).** Only Drupal `$S$` hashes are imported (decision 2). There is no plain-password import.
    - **`/mqapi` and `/file` (G-MQAPI, G-FILE).** Not served. POST to `/mqapi/*` is a `404`, so an external Mosquitto fails closed.
    - **Telephone (G8, G11).** A vehicle has an optional `phone` field: free text for the module's SIM number, at most 32 characters, digits, spaces and `+ - ( )` only (empty means none). The Vehicle tab shows it and lets the owner and admins edit it (`vehicle.update`, `vehicles.create`). It is imported from `ovms_cars.telephone` (`varchar(48)`; section 18). There are no SMS features: no sending, no inbound mail hook. The second vehicle password `userpass` is not imported.

    **Open, owner question** (one remains).

    1. **Utilisation retention — decided (owner 2026-12-17): (b) keep each day's row for 90 days.**

19. **UI data (owner UI review 2026-12-17).** The UI review (`~/Documents/Hermes-OVMS/plan/stage-4/ui-plan.md` section 5, gaps G1 to G7) needs these server data. Each rule is written in the section named; the contracts carry the shapes.
    - **G1 `totp_replayed`** (section 9.2, `http-v2.openapi.yaml`). `401` `totp_replayed` for a TOTP code that is right but was already used in its time step, distinct from `totp_invalid` (wrong). It is returned wherever `totp_invalid` is: login, reauth, inline `totp`, `me.totp.confirm`, `me.totp.disable`. Message: "This code was just used. Wait for the next code."
    - **G2 `Uplink.disconnected_at`** (sections 7.2, 7.6, 10). The time the last module session ended; `null` while connected and when never connected. `connected_at` is unchanged (the current session; absent when `kind` is `none`). The value is persisted with the vehicle state and survives a restart.
    - **G3 list search** (section 8.4). `q` and `total` on `users.list` and `admin.vehicles.list`; `offset`, filters and sort were added on 2026-12-19 (section 8.4).
    - **G4 push targets** (section 11). `PushTarget.last_used_at` and `last_error`, written on each delivery attempt and batched like section 7.6. The user can add an email target and delete any target of their vehicle; both operations already existed (`vehicle.push.create`, `vehicle.push.delete`), so no operation is added.
    - **G5 `User.last_login_at`** (section 9.2). Written on every successful sign-in on any interface, batched.
    - **G6 app connections** (sections 7.2, 8.4). `vehicle.apps.list` already existed. `AppPeer` gains `client_name` and `client_version`; it already had interface, `address` and `connected_at`. The owner sees the addresses of their own vehicle and an admin sees all. No new operation.
    - **G7 admin account actions** (section 9.2). New operations `user.sessions.list`, `user.sessions.delete` and `user.totp.reset`, all admin-only and audited. `user.totp.reset` also answers the review's question 3: an admin can clear a planted TOTP.

20. **Browser connections, location map, sessions (owner 2026-12-17).** The owner said: "We need to differentiate real apps from this browser connection. I find that confusing and so will the users. I think it makes sense to make an app connection (presumably also recording that connection to the car as an app connection), so the data is updated, but it needs to be made clear not just 'websocket'." and "For vehicle location, can we embed a small map on that page? Use a free map provider and minimise the (i) attribution by default." and, on a bug: "Under My Account, Sessions ... using Sign Out on the one created two hours ago seems to affect the current session." Each rule is written in the section named; the contracts carry the shapes.
    - **Web UI connections are labelled app connections** (sections 7.2, 8.4, 15). The web UI opens `/api/v2/ws?client=web`. The server still counts it as an app peer (the module's `Z<n>` and the app-connected notifications are unchanged). `AppPeer` gains `kind` (`app` or `web`, required), `user_agent` (a `ws-v2` peer only, at most 256 characters, optional) and `current` (optional, `true` on the caller's own WebSocket row when `vehicle.apps.list` is called over that WebSocket; absent over HTTP). For `web`, `client_name` is `OVMS web UI` and `client_version` is the server version. Other values of `client` are reserved; an unknown value is ignored. The Apps tab shows "Web browser" with the browser and OS from `user_agent`, and counts "Apps 1 · Browsers 2". `vehicle.apps.list` is ordered by `connected_at`, newest first.
    - **Location map** (sections 12, 14, 15, 8.4). The Status tab embeds a Leaflet map with raster tiles. New config `[http] map_tile_url` (default `https://tile.openstreetmap.org/{z}/{x}/{y}.png`; empty turns the map off) and `[http] map_attribution` (default `© OpenStreetMap contributors`); both reload. `api.get` gains `map` (`{tile_url, attribution}`, or `null` when off). The CSP gains `img-src 'self' data: <tile origin>`. The attribution is collapsed to a small (i) control by default and expands on click (the owner's choice; the OSM policy needs it to be reachable). OSM's tile usage policy allows low volume only and wants a valid `User-Agent` or `Referer`; an operator with heavy use sets their own tile server.
    - **Sessions** (section 9.2). `me.sessions.delete` clears the `ovms_session` cookie only when the deleted session is the caller's own cookie session. Deleting any other session never sends `Set-Cookie`. `me.sessions.list` is ordered by `last_used_at`, newest first.

21. **Sessions and email targets (owner 2026-12-17).** The owner said: "Sign out all other sessions: yes add the button" and "Email notification targets: need eMail verification before usable". Each rule is written in the section named; the contracts carry the shapes.
    - **Sign out all other sessions** (sections 8.4, 9.2, 15). New operation `me.sessions.deleteOthers`, `POST /api/v2/me/sessions/sign-out-others`, `204`. It revokes every session of the caller but the current one (cookie sessions deleted; token families deleted, `sid` revoked, WebSockets closed `4401`), never sends `Set-Cookie`, refuses API keys (`403` `forbidden`), needs no recent re-authentication (like `me.sessions.delete`) and writes one INFO audit line. It is also a WebSocket method. My Account → Sessions gets the button.
    - **Email targets need confirmation** (sections 11, 12, 15, 18). `vehicle.push.create` creates the email target with `verified: false` and mails one confirmation link (32-byte token, SHA-256 at rest, 24 hours, one use). New operations `push.email.verify` (`POST /api/v2/push/email/verify`, `{token}`, REST only, public; bad token `400` `link_token_invalid`) and `vehicle.push.resend` (3 per hour per target). Nothing is delivered to an unverified target. A target whose address is the owner's verified account email is verified at once. An unverified target is deleted after 7 days. Confirmation mails are account mail and count in `mail.max_per_minute`. `import-perl` imports email targets as verified. `PushTarget` gains `verified` (required for `mail`, absent for other types).
22. **First-user walkthrough findings (orchestrator, applying owner rules: Perl parity and a usable first install; 2026-12-18).** A first-user walkthrough found three faults. Each rule is written in the section named. **Status (2026-12-18):** the first rule (an owner change keeps the car) is **confirmed by the owner, 2026-12-18**. The second rule (history on in the sample config) is **confirmed by the owner, 2026-12-18** ("a new install stores history"). The third rule is a documentation fix.
    - **Changing a vehicle's owner keeps the car** (sections 7.1, 7.6, 9.1, 15). After `vehicle.update` with a new `username`, the live metrics, the persisted records and the connection times were gone: the Status tab said "No module data yet" and "Last seen: Never" for a module that had been connected for minutes. Now an owner change keeps the live metrics and records, the persisted records and vehicle state (`ptoken`, `last_update`, `phone`, `disconnected_at`), the history rows and the push registrations. (Refined by section 28, security review sec0, SEC0-6, confirmed by the owner 2026-12-18: the push registrations of users other than the new owner are deleted, and active grants are revoked.) It moves the MQTT retained state from `ovms/<old>/<v>/` to `ovms/<new>/<v>/`. The module's MP and MQTT sessions are closed, because the topic and credentials' user change, and the module reconnects by itself. App sessions of the old owner for that vehicle are closed. The web UI's Change owner confirmation says: "The module is disconnected and reconnects by itself. The car's data stays." This replaces the earlier rule that a move cleared live state and records.
    - **History is on in the sample config** (sections 7.5, 12). Perl stored history by default, and a sample with `backend = "none"` gave a first install an empty History tab, no utilisation and no message log. `ovms-server-x.sample.toml` sets `[history] backend = "sqlite"` with `url` empty, which means `sqlite:<data_dir>/history.db`. The built-in default when the key is absent stays `none`; the sample differs on purpose.
    - **Install guide fixes** (`docs/deploy/install.md`). The module password is shown from the **Settings** tab (not **Vehicle**). Any signed-in user adds a vehicle in the web UI (Vehicles, Add vehicle); admins also from Admin, Vehicles.

**Owner answers of 2026-12-16 to the open questions:**

- The inline `current_password` of `me.password.set` and `me.update` stays as an alternative to a recent re-authentication (section 9.2).
- `import-perl` imports history only with `--history` (decision 6, section 18).
- The import accepts only `$S$` hashes (decision 2).
- `entries_refused` counts refused retained publishes, for size and for the 8 MiB per-user cap, as section 7.1 says. A history record over 65,535 bytes is counted in `records_dropped`.
- A vehicle id that two Perl owners share: `import-perl` keeps the first and reports the rest, naming both owners (section 18).

## 26. Discussions: support and forum (optional features)

Source: the planning spec `~/Documents/Hermes-OVMS/plan/stage-5/SPEC-support-forum.md` and its owner decisions of 2026-12-16 and 2026-12-17 (section 28). Vehicle access grants and the access log are core and are in section 8.4. The registration checks are in section 9.1. A rule marked **(stage 6)** is built in stage 6. Most tables and columns it needs are built in stage 5 (section 19); the exceptions are migrations 0016 and 0017 of stage 6 (section 26.14). Section 26.14 changes the sentences of 26.2 to 26.10 that it contradicts, and where it and an older sentence disagree, 26.14 wins.

### 26.1 Build-time features

- **Features.** The `ovms-server-x` crate has the Cargo features `forum` and `support`. Each turns on the shared crate `ovms-discuss`. Both are off by default.
- **Feature `site`** (owner, 2026-12-21, S1). The website itself, that is the home page `/` and the landing pages `/aboutus`, `/users`, `/developers`, `/buy`, `/certificates` and `/privacypolicy`, is the Cargo feature `site` of `ovms-server-x`, like `forum` and `support`: off by default, no runtime switch, built means on. It turns on `ovms-http/site` and, with `forum` or `support`, `ovms-discuss/site` (`crates/ovms-server-x/Cargo.toml:11`). The landing routes are served under `[http] ui_path` by `ovms-http`'s `site::landing`, from the live config snapshot on every request, not by static routes, so a reload of `ui_path` moves them at once; the discussion SSR router serves only the forum pages. Without `site` the server writes no landing head (those paths get the default index head) and `/sitemap.xml` lists no landing URL (`crates/ovms-http/src/site.rs:86-87, 399-401, 563-567`). The web UI hides the landing items and treats the landing paths as unknown (section 15.1). The openvehicles.com build uses `--features site,forum,support`.
- **No runtime switch.** A feature that is built is on. A `[forum]` or `[support]` section in a build without that feature is ignored with one startup WARN, component `config` (section 12).
- **Always built:** vehicle access grants, the access log, the `moderator` and `support` flags, and the CAPTCHA and StopForumSpam checks. Attachments belong to `ovms-discuss`, so they exist only with a feature.
- **Schema.** Every table of this section is created by the normal migrations in every build, on both engines (section 10). Switching a deployment to a build with a feature needs no migration step.
- **Version and discovery.** `--version` appends the built features (section 18). `api.get` returns `features`, an array of the built feature names, in the order `site`, `forum`, `support` (section 8.4; `crates/ovms-server-x/src/lib.rs:59-67`).
- **Contracts.** The forum and support operations are v2 operations in http-v2.openapi.yaml. An operation that exists only with a feature carries `x-feature: <name>`: `forum` for `forum.*`, `support` for `support.*`. An operation both features need (`discuss.preview`, `files.create`, `files.get`) carries `x-feature: "forum,support"`, a comma-separated list that means "built when any of them is built". The guard test compares the router with the operations whose `x-feature` is unset or built (section 17).
- **Default build.** It answers `404` `not_found` for every operation with an `x-feature`, for `/files` and for `/discuss/unsubscribe`. `/forum` and `/support` are web UI paths: a build without the feature has no menu item for it and treats that path as an unknown path (section 15.1). The landing paths without `site` are unknown paths in the same way.
- **CI** builds, lints and tests twice: with default features and with `--features site,forum,support` (section 18).

### 26.2 Threads and data

Forum topics and support tickets are the same object, a **thread** of **posts**. They differ in who can see them.

| | Forum topic | Support ticket |
| :-- | :-- | :-- |
| Read | Everyone, signed in or not | The person who opened it, support engineers, admins |
| Write | Signed-in users with a verified email | The same people as read |
| Lives in | A category tree | One support queue |
| Extra fields | `pinned`, `locked` | `status`, `assignee`, linked vehicle |
| Search engines | Indexed | Never (`noindex`, not in any sitemap) |

- All SQL lives in `ovms-store` behind a `DiscussStore` trait, as for the other stores (section 10). The tables:
  - `discuss_categories`: `id`, `parent_id`, `slug`, `title`, `description` (Markdown), `position`, `read_only` (only moderators start threads, for example Announcements), `legacy_tid`. A category tree is at most 4 levels deep. A category with children may also hold threads.
  - `discuss_threads`: `id`, `kind` (`forum` or `ticket`), `category_id` (forum only), `title`, `slug`, `author_id` (nullable), `author_name`, `created_at`, `last_post_at`, `post_count`, `pinned`, `locked`, `hidden`, `status`, `assignee_id`, `vehicle_key`, `legacy_nid`, and from stage 6 `deleted_at` and `deleted_by` (section 26.14).
  - `discuss_posts`: `id`, `thread_id`, `kind` (`post` or `event`), `author_id` (nullable), `author_name`, `body` (Markdown), `event` (for `kind` `event`: a short JSON object, rendered by a template), `created_at`, `edited_at`, `edited_by`, `hidden`, `hidden_by`, `reviewed_by` (nullable), `reviewed_at` (nullable), `legacy_cid`, and from stage 6 `deleted_at` and `deleted_by` (section 26.14).
  - `discuss_follows`: (`user_id`, `thread_id`), or (`user_id`, `category_id`), or (`user_id`, the support queue). A category row has `seen_at` from stage 6 (section 26.14).
  - `discuss_reads`: (`user_id`, `thread_id`, `last_read_post_id`, `mailed`).
  - `discuss_attachments`: section 26.8.
  - `discuss_reports`: `id`, `post_id`, `reporter_id`, `reason`, `created_at`, `resolved_by`, `resolved_at`.
  - `discuss_user_settings`: `user_id`, `forum_mail` (default on), `queue_mail` (support engineers, default on), `muted_until`, `muted_by`, `mute_reason`, and from stage 6 `category_mail`, `digest_sent_at`, `category_mail_day` and `category_mail_count` (section 26.14).
  - `discuss_post_revisions` and `discuss_category_queue`: stage 6, section 26.14.
- `author_name` is kept with each thread and post, so an imported author with no account, and a deleted account, still show a name.
- Unread counts are computed from `discuss_reads` and the post `id` of `discuss_posts`, on an index on (`thread_id`, `id`).
- **No private staff notes** on tickets in the first version. They can be added later as another post kind (owner, 2026-12-16).

### 26.3 Pages and URLs

The forum and support pages are **React pages of the web UI**, inside the site frame (section 15.1): the same top bar, theme and shadcn/ui components as the rest of the site. They read and write through v2 JSON operations (section 8.4, `http-v2.openapi.yaml`). The server renders no HTML for them, except the head and a plain copy of the content of the public forum pages that it writes into the index page for search engines (section 26.14): the `askama` templates, the embedded script, the `/discuss/assets/` files and the HTML form posts of the first design are gone.

| Path | Page | Operations |
| :-- | :-- | :-- |
| `/forum` | Category tree with counts and the latest post of each; below it the latest threads | `forum.categories.list`, `forum.threads.list` |
| `/forum/latest`, `/forum/unanswered` | Thread lists across categories | `forum.threads.list` (`view`) |
| `/forum/following` | Two cards: the caller's followed threads, unread first, and the followed categories (stage 6; sections 26.6, 26.14) | `forum.threads.list` (`view=following`), `forum.categories.list`, `forum.category.unfollow` |
| `/forum/c/{category-slug}` | A category: sub-categories, then threads (pinned first, then by `last_post_at`), 50 per page | `forum.categories.list`, `forum.threads.list` (`category`), `forum.category.follow`, `forum.category.unfollow`, `forum.category.seen` |
| `/forum/t/{id}/{slug}` (`?post={post_id}`) | A thread, 25 posts per page, with the reply box and the edit and report controls | `forum.thread.get`, `forum.posts.create`, `forum.post.update`, `forum.post.delete`, `forum.post.revisions.list`, `forum.post.report`, `forum.thread.follow`, `forum.thread.unfollow`, `forum.read.mark`, `discuss.preview`, `files.create` |
| `/forum/p/{post_id}` | Redirects to the post on its page | `forum.post.get` |
| `/forum/new` (`?c={category-slug}`) | New topic form | `forum.threads.create`, `discuss.preview`, `files.create` |
| `/forum/search?q=` | Search (section 26.7) | `forum.search` |
| `/forum/settings` | The caller's mail settings and follows | `forum.settings.get`, `forum.settings.update` |
| `/forum/mod`, `/forum/mod/review`, `/forum/admin` | Moderation queue; review queue (section 26.7); category management (admins). Built in stage 5 (section 26.13); their operations (queue, review, mute, delete as spammer, categories) are in the contract. The moderate actions on a thread or post are `forum.thread.moderate` and `forum.post.moderate` | |
| `/support`, `/support/new`, `/support/t/{id}` | Support (section 26.5) | `support.tickets.list`, `support.tickets.create`, `support.ticket.get`, `support.ticket.update`, `support.posts.create`, `support.read.mark`, `support.ticket.request_access`, `support.post.update`, `support.post.delete`, `support.post.revisions.list`, `vehicle.grants.create`, `vehicle.grant.delete`, `discuss.preview`, `files.create` |

- **Not React pages.** These stay on the server: the three RSS feeds `/forum/rss.xml`, `/forum/c/{slug}/rss.xml` and `/forum/t/{id}/rss.xml`, `/sitemap.xml` and `/sitemap-{n}.xml`, and `/robots.txt` (stage 6; section 26.14), the mail unsubscribe page `/discuss/unsubscribe` (section 26.6), the attachment routes `POST /files` and `GET /files/{id}/{name}` (section 26.8) and `/api/`. Reply and edit have no URL: they are controls on the thread page.
- **Routes.** The server serves the web UI's index page for every path that no server route handles (the API, the WebSocket paths, `/files`, `/discuss/unsubscribe`, the three feeds, `/sitemap.xml`, `/sitemap-{n}.xml` and `/robots.txt`), so a reload or a shared link to `/forum/t/{id}/{slug}` works. For the public forum pages it serves the index page with server-written content (section 26.14). A proxy in front forwards everything except `/firmware/` and `/plugins/` (section 27.2).
- **Anonymous readers.** A visitor who is not signed in reads the forum: `/forum`, the lists, categories, threads, search and attachments of public threads. Every category is public in the first version, and a hidden thread or post is not shown to anyone but moderators and admins. The forum controls that write (reply, new topic, follow, report, preview, upload) are replaced for an anonymous reader by a Sign in link with `return_to` set to the current path (sections 9.2, 15).
- **Support needs sign-in.** `/support` for a visitor who is not signed in goes to `/sign-in` with `return_to` (section 15.1). The support operations answer `401` without a credential. A ticket that the caller may not see is `404`, as in section 26.5.
- **Write needs a verified email.** A signed-in user with no verified email, or a disabled or muted account, sees the forum read-only with the reason (section 26.7); the operations answer `403` with `email_not_verified`, `account_disabled` or `muted`.
- **Addresses.** A thread URL carries the id and the slug. The id decides: a wrong slug is not an error, and the page replaces the address by the canonical slug (a client-side replace, not a redirect). An unknown or hidden id, or a ticket's id on a forum URL, shows the frame with "Not found" (status `404`, section 26.14). Category slugs are unique in the whole tree.
- **State-changing requests** are POST, PUT, PATCH and DELETE and need a matching `Origin`, as every other state change (section 9.2). The pages use the `ovms_session` cookie.
- **Return after sign-in.** "Sign in" in the pages links to `/sign-in` with `return_to` set to the current path (section 9.2).
- **Look.** There is no separate stylesheet. The pages use the colour tokens, Inter font and dark and light setting of section 15, and the same components as the rest of the UI.
- **Caching.** Every operation under `/api/v2` answers `Cache-Control: no-store` (section 8.4). The feeds, the sitemap and `robots.txt` answer `public, max-age=300`, and the rendered forum pages `no-cache` (section 26.14). Attachments keep the caching of section 26.8. The operations do not cache the reads of anonymous readers on the server.
- **Search engines.** The public forum pages are rendered by the server for crawlers and readers alike (section 26.14): a title, a description, a canonical link, Open Graph tags, the content as semantic HTML and the data as JSON. The sitemap and the feeds are in section 26.14. Tickets are never indexed: the server answers the index page for `/support` and everything below it with `X-Robots-Tag: noindex`, and so for `/forum/search`, `/forum/new`, `/forum/settings`, `/forum/following`, `/forum/mod` and `/forum/admin` and everything below them, and the pages add `<meta name="robots" content="noindex">`.
- **Limits.** A request over a limit answers `429` with `Retry-After` and the page shows the server's message (section 26.9).
- **Operation stages.** The support operations, `discuss.preview`, the attachment routes and the `forum.*` operations of sections 26.12 and 26.13 are built in stage 5. At the start of stage 6, `forum.post.delete`, `forum.settings.get`, `forum.settings.update`, `support.post.update` and `support.post.delete` answer `501` `unavailable`, and `forum.post.update` serves the stage 5 rule (the author at any time, section 26.12). Section 26.14 builds them in stage 6 and adds the operations it names. A stage 6 operation answers `501` `unavailable` before that.

### 26.4 Markdown in, HTML out

- Only Markdown is stored. It is rendered on output. The rendered HTML may be cached in memory and is never stored.
- **Renderer.** `pulldown-cmark` with tables, strikethrough, task lists and footnotes. Raw HTML in the source is escaped and never passed through. Headings render two levels down (`#` becomes `<h3>`).
- **Sanitiser.** `ammonia` runs on the result as a second layer, with a fixed allow-list of tags and attributes. Link schemes are `http`, `https` and `mailto`. Every link gets `rel="nofollow ugc noopener"`.
- **Images.** `![](attachment:{id})` renders the attachment. Any other image renders as a plain link to its URL, so a post never loads a third-party image. The renderer enforces this rule. The Content Security Policy is the one of section 14 and does not enforce it.
- **Limits.** A title is 5 to 150 characters. A body is 1 to 32 KiB of Markdown. A title and a username hold no bidi control character (U+202A to U+202E, U+2066 to U+2069); a title that does is `400` `validation` (section 30, F5). A title also holds no control character (below 0x20, and 0x7F), at create and at edit; one that does is `400` `validation` (section 31, L8).
- **Nesting** (section 30, D29). A container (quote, list) nested deeper than `[forum] max_nesting` (default 20) levels is rendered as escaped plain text. The cap sits inside the Markdown renderer itself, so the posts of feeds, server-rendered pages, revisions and mail all get it (section 31, N8). A mail renders a post once, not once per recipient.
- **Links** (section 30, E11). A link that starts with `//` or `/\` is an external link, not an internal one. A fragment link (`#…`) is handled inside the single-page app.
- **Preview.** `discuss.preview` (`POST /api/v2/discuss/preview`) takes the Markdown and answers the rendered HTML fragment `{html}`. It is for signed-in users only, and limited to `[limits] previews_per_minute` (default 30) per user (`429` `rate_limited`). Every post is delivered with its rendered `html`: the browser never renders Markdown. The raw `body` is sent only to the author of a post and to moderators (forum) or support engineers and admins (tickets), for the editor.
- **Mail** uses the same renderer for the HTML part. The plain-text part is the Markdown source, with the transfer encoding of section 11.
- **Test.** A corpus of script tags, `javascript:` links, event attributes, data URIs, raw HTML and nested Markdown and HTML renders inert.

### 26.5 Support tickets (feature `support`)

**Opening.**

- Any signed-in, enabled account with a verified email can open a ticket at `/support/new`: a title, a Markdown body, attachments, and optionally one of the caller's own vehicles. A vehicle the caller does not own is refused as a link.
- The new-account limits of the forum (section 26.9) do not apply to tickets, so a new owner can attach logs and pictures at once.
- An account opens at most `tickets_per_day` (default 5) tickets a day, and posts at most `ticket_posts_per_hour` (default 30) an hour.

**Queue and status.**

- The statuses are `open` (waiting for support), `answered` (waiting for the user) and `closed`.
- A post by the opener sets `open`. A post by support sets `answered`. Either side can close.
- A post by the opener on a closed ticket reopens it within 30 days. After that the ticket is locked, and the opener is invited to open a new one. A post by a support engineer on a closed ticket reopens it as `answered`.
- **`status_at`.** Each thread keeps `status_at`, the time of its last status change. The 30-day window counts from `status_at` of the closed ticket, and the auto-close age counts from `status_at` of the `answered` ticket.
- **Auto-close.** An `answered` ticket with no reply from the opener for `auto_close_days` of `[support]` (default 14) is closed, with one mail to the opener. The sweep runs at startup and then every hour. It writes the event post under the author name `support`, with no user id (`author_id` NULL).
- **Assignment.** A support engineer can take a ticket or assign it to another support engineer. Unassigned tickets are visible to every support engineer.
- Status changes, assignment and grant events are `event` posts in the thread, so the history reads top to bottom.
- `/support` shows a user their own tickets. It shows support engineers the queue, filtered by status, assignee (a username, `me` or `none`) and opener (`support.tickets.list`). Closing and assigning is `support.ticket.update`; replying is `support.posts.create`. Only `closed` can be set as a status: a reply reopens (Queue and status, above).
- **Edit and delete.** Section 26.14 (window, revisions, soft delete) applies to ticket posts, with support engineers and admins in the moderator's role. Event posts cannot be edited or deleted.

**Who sees what.**

- A ticket is visible to its opener, every support engineer and admins. Nobody else can tell that it exists: every other request, for an operation on the ticket, a reply or an attachment, answers `404`. This includes a moderator who is not a support engineer.
- A support engineer sees the linked vehicle's id and name only. Anything else, module summaries included, needs a grant or the summary link of the ticket (section 8.6).
- **Cookie only** (section 30, F8). The support operations take the sign-in session cookie only. A bearer JWT is refused with `403` `forbidden`, as an API key is.

**Grants from a ticket.**

- **Grant panel.** On a ticket with a linked vehicle and an assignee, the opener sees a panel: "Give `<assignee>` access to `<vehicle>`", read, or read and command, for 24 hours, 48 hours or 7 days. It calls `vehicle.grants.create` (section 8.4) with the assignee as `grantee` and `ticket_id` set. Each active grant of the panel has Revoke, which calls `vehicle.grant.delete`. `support.ticket.get` says whether the panel is offered (`can.grant`) and lists the grants of the ticket.
- **Asking for access.** The assignee can press "Request access" (`support.ticket.request_access`). That adds an event post and mails the opener. It grants nothing by itself.
- **Grant panel values.** The panel sends `perms` as `read` or `read,command`, and `expires_at` as the current time plus 24 hours, 48 hours or 7 days.
- **Event mail.** Only two events mail anyone: the auto-close (to the opener) and the access request (to the opener). Assignment, status changes by a person and grant events mail nobody.
- **The grants of a ticket follow its assignee** (section 30, D9, D10, D11). Reassigning the ticket revokes the grants made from the panel. A grant made from an access offer (section 26.13) is moved instead: it ends at its original expiry, which is the offer time plus the offered hours, and the new assignee gets the remaining time only (no grant when none is left). A longer grant needs a new offer from the opener. Closing the ticket revokes them all. An offer cannot be made or changed on a closed ticket: `support.ticket.update` with `support_access` on a closed ticket, or on one the same patch closes, answers `409` `conflict` (D10). A moved grant keeps the original expiry, taken from the ticket's grant history (the latest grant of the ticket with the offered permissions). A move with under one hour left makes no grant, because a grant is at least one hour (section 8.4). The moved grant mails the new assignee, under the grant mail cap of section 8.4 (D21). When an account loses the `support` flag, its grants that have a `ticket_id` are revoked and its tickets are unassigned (D11). The unassignment writes no event post: it is an account event, not a ticket one.
- **Reopening restores no grant** (owner, 2026-12-17). The opener grants again from the panel.
- **Activity in the ticket.** While a ticket has grants, the thread shows the access-log rows of those grants (section 8.4) in time order with the posts: views, commands and grant events. `support.ticket.get` returns them as `activity` (oldest first, at most 1000); the page puts them between the posts by time. They are read from the access log when the request is served, and are never copied into posts. Rows of another ticket's grant are never shown.
- **Configuration.** `[support]` has `auto_close_days` (section 12). The rate limits are in section 26.9.

### 26.6 Following, mail and unread

- **Automatic follows.** Starting or replying to a thread follows it. A ticket's opener and assignee follow it. Support engineers follow the support queue unless they turn it off.
- **Manual follows.** A user can follow or unfollow a thread (`forum.thread.follow`, `forum.thread.unfollow`) or a category (`forum.category.follow`, `forum.category.unfollow`; stage 6, section 26.14) on its page.
- **One mail per thread until read** (forum threads). A follower gets one mail for the first new post in a thread after their last visit, and no more mail for that thread until they open it again (the `mailed` column of `discuss_reads`).
- **Ticket mail** is not gated this way. Every ticket post mails the other side: the opener, or the assignee, or all support engineers who follow the queue while the ticket is unassigned.
- A user can turn off all forum mail, and choose immediate, digest or no category mail, in `/forum/settings`. Ticket mail cannot be turned off while the user is a participant.
- **Headers.** Each mail carries `Message-ID`, and `In-Reply-To` and `References` that point to the thread's first mail. It carries `List-Unsubscribe` and `List-Unsubscribe-Post: List-Unsubscribe=One-Click` (RFC 8058), which point to a signed one-click URL that unfollows the thread (a category mail's URL unfollows the category, section 26.14). The URL is signed with HMAC-SHA-256 under a key derived from `[auth] data_key_file`. A tampered URL is refused. The token expires after 365 days. `GET /discuss/unsubscribe` shows a confirm page, and the `POST` of its button (and the one-click `POST` of the mail client) unfollows. A mail client's one-click `POST` has the token in the query string and only `List-Unsubscribe=One-Click` in the body, so the server reads the token from the query when the body has none (section 31, N5). The digest (section 26.14) carries the same two headers and a settings link; its token sets `category_mail` to `off` (section 31, L10).
- **Delivery** uses the existing bounded mail path (section 11). It never blocks a post. An overflow is counted and logged. Category mail and the digest use the separate bulk class of section 11 (section 31, N4); thread and ticket mail keep the notification and account classes.
- Discussion mail needs `[mail]` and `[http] public_url`. Without them no discussion mail is sent, with one startup WARN. Reply by email is not supported. Follow and category mail also need the data key, which signs the unsubscribe URL (section 12). When the key cannot be loaded, no follow mail and no category mail is sent, and the server logs one ERROR at start, instead of signing with an all-zero key (section 31, L11).
- **Read markers.** Showing posts moves `last_read_post_id` forward to the last post shown, never back, and clears `mailed`. The reads `forum.thread.get` and `support.ticket.get` change nothing; the page calls `forum.read.mark` or `support.read.mark` with the last post it showed. This applies to tickets in stage 5.
- **Following page (stage 6).** `/forum/following` (signed in, `noindex`) has two cards (section 26.14). **Threads** lists the caller's followed threads, those with unread posts first and then the rest, each group by latest activity, 50 per page. Each row shows the title, the category, the last post time and the caller's unread count, and links to the first unread post. **Categories** lists the followed categories with the count of new threads since the caller last opened each, and an Unfollow button. The `following` view of `forum.threads.list`, the `unread` member and `first_unread_post_id` are built in stage 5, with the older order (latest activity only); the unread-first order, the Categories card and the page are stage 6.
- **Unread markers (built in stage 5, section 26.12).** For a signed-in reader, every forum thread list (category, latest, unanswered, unread, following) marks threads that have posts newer than the reader's `last_read_post_id`, with the count. A thread the reader has never opened counts as all unread only if the reader follows it. Otherwise it shows no count, so the forum does not start fully unread.
- **Following tab (stage 6; moved from the top bar, owner 2026-12-21, S3).** A signed-in user sees the Following tab of the forum index tab bar (section 26.12) with the count of `forum.following.count` (section 26.14) beside it (`web/src/site/forum/tabs.tsx:82-109`): the followed threads that have unread posts, plus the followed categories with new threads. The web UI shows the sum of the two numbers, and nothing when the sum is 0; it shows `99+` above 99. It reads the count when a forum page opens and every 5 minutes while the browser tab is visible (`tabs.tsx:20-57`). Both counts leave out deleted threads and deleted posts, as the Following page does (section 31, L7).
- **Opening a thread (the server part is built in stage 5)** without `post` or `page` returns the page that holds the reader's first unread post (`first_unread_post_id` of `forum.thread.get`), and the page shows a "New" divider before it.
- **Category follow (stage 6).** Following a category mails one message per new thread in it, subject to `forum_mail` and to the choice of immediate, digest or no category mail, with a daily cap (section 26.14). Stage 5 already mails each follower at once, without the choice or the cap, when a thread is created in the category. Replies in that thread mail only if the user also follows the thread. Following a category does not follow its sub-categories. Section 26.14 and section 31 (N4) replace the stage 5 "at once" rule: a thread of an unreviewed author or of a young account is held for review.

### 26.7 Writing rules and moderation

The writing rules apply to tickets and to the forum, both built in stage 5. **Editing and deleting a post** is built in stage 6 for forum posts and ticket posts alike, by the rules of section 26.14, which replace the Edit and Delete rules below. In stage 5 a ticket post cannot be edited or deleted. Moderation, the review queue, search and the category tree are built in stage 5 (sections 26.12 and 26.13).

- **Who writes.** An enabled account with a verified email. An OIDC sign-in counts as verified when the provider says so (section 9.2).
- **Edit.** The author can edit their post within `[limits] edit_window_hours` of posting (default 24), and a moderator can edit any post at any time. Every edit keeps the earlier version and shows an edit marker with the time and the editor (section 26.14).
- **Delete.** A delete is soft. The author can delete their post within the window, and a moderator at any time. The reader sees a tombstone or nothing, by the rules of section 26.14. A thread starter who deletes the first post deletes the whole thread when nobody else has a visible post in it.
- **Locked** threads and **read-only** categories refuse new posts except from moderators.
- **Moderators** (and admins) can hide and unhide posts and threads, lock, pin, move a thread to another category, edit any post, and resolve reports. They can also restore a deleted post (section 26.14).
- **Mute.** A moderator can stop an account posting until a date. A muted account can still read and use support.
- **Report.** Any signed-in user can report a post once, with a short reason. A post that is deleted, or that the caller cannot see, or an unknown id, answers `404` (section 31, I3). Reports appear in `/forum/mod`, with a count in the header for moderators.
- **Edit checks** (section 30, D14; section 31, N11). A post edit, in the forum and in tickets, uses the full checks of a new post: muted accounts, a verified email, an enabled account, the post rate (an edit counts toward the rate of a create of that kind), and the new-account link and attachment rules. An edit by anyone who is not a moderator clears `reviewed_at` and `reviewed_by`, so the post returns to the review queue. A delete needs only an enabled account: a muted user, or one with no verified email, may still delete their own post.
- **Moderator actions and ticket posts** (section 31, N1). `forum.post.moderate` loads the post through the `forum_post(id)` accessor of section 30, D1, which covers `hide`, `unhide` and `restore`. A ticket post answers `404` to every moderator action and stays as it is.
- **Delete as spammer.** Allowed only when the target owns no vehicles and either has forum content (a thread or a post) or registered itself (`auth.register` or an OIDC first sign-in) within `[forum] spammer_max_age_days` (default 30); otherwise `409` `ask_admin` and nothing changes (section 30, D12). One moderator action. It disables the account and closes its sessions, deletes its threads and posts, reports it to StopForumSpam when configured (section 9.1), and then removes the account through the normal deletion path (section 9.1). The StopForumSpam evidence does not name the moderator. It needs a confirmation step that shows how many posts go. The legacy HTML route for it, `/discuss/u/{username}/spammer`, is removed: a `POST` to it answers `404`, and a `GET` falls through to the web app (section 30, F10). Only the JSON operation `forum.user.spam` deletes a spammer.
- **Record.** Every moderator action is one INFO line, component `discuss`, naming the moderator and the target. Hidden content stays until an admin purges it from `/forum/mod`.
- **Post-moderation.** Posts appear at once. Moderators and admins review them afterwards, and nothing is held.
- **Review queue.** `/forum/mod/review` lists visible forum posts (not hidden, not deleted) with `reviewed_at` unset, oldest first, and shows one post at a time with its thread title and the post before it. The actions are: OK and next (marks it reviewed), hide, edit, lock thread, mute author, and delete as spammer. Every action except edit also marks the post reviewed and moves to the next post.
- **Shared mark.** A post reviewed by one moderator leaves every moderator's queue. Posts by moderators and admins, and event posts, are created already reviewed. Ticket posts are never in the queue. Imported posts are created reviewed.
- **No mail.** The review queue sends no mail. The moderator header shows the queue count next to the report count.
- **Logging.** "OK" is not logged. The other actions are logged as above.
- **Search.** It covers the titles and bodies of visible forum posts (deleted posts and the posts of a deleted thread are not in it), on SQLite FTS5 or on MariaDB and MySQL `FULLTEXT` (InnoDB). The engine-specific SQL stays in the engine module (section 10). Tickets are never in forum search. Search is limited to `search_per_minute` (default 20) per source address.
- **Categories.** Admins manage the tree in `/forum/admin`: create, rename, describe, move, reorder, set `read_only`, and delete when empty. The tree is cached in memory and reloaded on change.

### 26.8 Attachments (features `forum` and `support`)

- **Storage.** Files are stored under `<server.data_dir>/files/<first two hex>/<sha256>`, de-duplicated by content. Each upload has a `discuss_attachments` row: `id`, `uploader_id`, `thread_id`, `post_id`, `sha256`, `kind` (`image` or `file`), `content_type`, `size`, `name` (the original file name, cleaned), `width`, `height`, `created_at`.
- **Upload.** `POST /files` (`files.create`, multipart, one file, a sign-in session) answers `{"id": n, "markdown": "..."}`: the attachment id and the Markdown to insert. The generic 64 KiB body buffer of section 14 does not apply to this route. The handler checks `Origin` and the sign-in first, then reads at most `attachment_max_bytes` (default 10 MiB) + 64 KiB within 120 s. Every other route keeps the caps of section 14. **Order of checks** (section 30, D31): `Origin`, sign-in, the `uploads_concurrent` gate, the upload rate, the quota and `Content-Length` are checked before any body is read; the body is passed on as `Bytes` without copies. At most `[limits] uploads_concurrent` (default 4) uploads run at once, and a further one answers `503` `unavailable`. Over the rate the answer is `429`, over the quota `403` `quota_exceeded`, and over the cap `Content-Length` answers `413`. Downloads stream the file with `tokio::fs` and never read it whole.
- **Attaching.** The editor uploads each file with `POST /files`, inserts the returned Markdown, and sends the ids in `attachments` of the new post (`forum.threads.create`, `forum.posts.create`, `support.tickets.create`, `support.posts.create`, or a post edit). The server attaches those uploads to the post. An id that is not an unattached upload of the caller is `400` `validation`.
- **Unattached uploads.** An upload that is not yet in a post is visible only to its uploader.
- **Images** are PNG, JPEG, WebP and GIF. They are recognised by decoding with the `image` crate, never by extension or by the declared type. Decoding is limited to 50 megapixels. PNG, JPEG and WebP are re-encoded after the EXIF orientation is applied, which removes all metadata, GPS location included. WebP is stored as PNG. An image longer than 4096 px on its long side is scaled down. GIF is stored as given, after a full decode check, because it carries no EXIF. SVG is refused.
- **Other files** are allowed by extension, with a content check where one exists: `.txt`, `.log`, `.csv`, `.json`, `.pdf`, `.zip`, `.gz`, `.dbc` and `.crtd`. Anything else is refused. A non-image file uploads for anyone: a ticket takes any allowed file, and ticket files are private. A forum thread, reply or edit that attaches a non-image file uploaded by the caller is refused `403` `forbidden` until the caller has a reviewed post. Moderators are exempt, because their posts are reviewed on creation. The check runs before anything is stored (section 30, E12; `api_forum::forum_files_allowed`).
- **Serving.** `GET /files/{id}/{name}` (`files.get`) checks that the caller may see the thread. An attachment of a deleted post answers `404` to everyone except moderators and admins (support engineers and admins for a ticket; section 26.14). An attachment of a deleted ticket post, or of a deleted ticket, is visible only to support engineers and admins, never to the opener (section 31, N7). Every response carries `X-Content-Type-Options: nosniff` and `Content-Security-Policy: sandbox`. Images are served inline with their type. Every other file is served as `application/octet-stream` (`text/plain` for `.txt` and `.log`) with `Content-Disposition: attachment`.
- **Caching.** An attachment in a public forum thread is `Cache-Control: public, max-age=31536000, immutable`, except an attachment of a hidden post and an attachment of a post that no moderator has reviewed yet, which are `private, no-store` (section 30, E12, F11). An attachment in a ticket is `private, no-store`, and a stranger gets `404`.
- **Lifetime.** An upload not used in a post within 24 hours is deleted. A file whose last attachment row goes is deleted from disk.
- **Limits.** `uploads_per_hour` (default 30) per account, and `attachment_quota_bytes` (default 200 MiB) per account in total.
- **Backups.** `<server.data_dir>/files` is part of the data that must be backed up with the database (deployment docs).

### 26.9 Discussion limits

All are `[limits]` keys with these defaults.

| Limit | Default | Key |
| :-- | :-- | :-- |
| Forum posts | 30 /hour per account | `forum_posts_per_hour` |
| Forum threads | 10 /hour per account | `forum_threads_per_hour` |
| New account (younger than `new_account_hours`, default 24): forum posts | 3 /hour, no links, no attachments | `new_account_posts_per_hour` |
| Tickets | 5 /day per account | `tickets_per_day` |
| Ticket posts | 30 /hour per account | `ticket_posts_per_hour` |
| Reports | 10 /hour per account | `reports_per_hour` |
| Uploads | 30 /hour per account; 10 MiB each; 200 MiB per account | `uploads_per_hour`, `attachment_max_bytes`, `attachment_quota_bytes` |
| Search | 20 /min per source address | `search_per_minute` |
| Edit and delete window (author; stage 6) | 24 hours after posting; `0` = no limit | `edit_window_hours` |
| Soft-deleted content kept (owner, 2026-12-22; section 26.14) | 30 days after the delete; `0` = never purged | `deleted_content_days` |
| Category mails (immediate; stage 6) | 20 /day per user | `category_mails_per_day` |
| Grants | 20 /hour per owner; 10 active per vehicle; at most 30 days | `grants_per_hour`, `grants_per_vehicle`, `grant_max_days` |

A request over a limit answers `429` `rate_limited` with `Retry-After` (section 14), and the page shows the message. The file quota is `403` `quota_exceeded`. A post edited or deleted after its window is `403` `edit_window_closed`, not `429`. `edit_window_hours`, `deleted_content_days` and `category_mails_per_day` hot-reload; the others are read at startup (section 14). A test of each limit first proves that the normal path works.

### 26.10 Split view

- **Two panes on wide screens.** At a viewport width of 1100 px or more, list pages and thread pages share one layout: the list on the left (about 40 %), the selected thread or ticket on the right. Below that width the layout is one column.
- **Same URLs.** A thread URL (`/forum/t/{id}/{slug}`, `/support/t/{id}`) shows both panes. The right pane holds the thread. The left pane holds the list the reader came from, carried as a `from` query parameter that names one of the list pages (`latest`, `unanswered`, `following`, `c/{category-slug}`, `review`, the support list with its filters). Without `from`, the left pane shows the thread's category (forum) or the caller's support list.
- **Client-side.** Both panes are React components in the site frame. A click on a list item changes the route with the UI's router (a History API `pushState`) and loads only the right pane with `forum.thread.get` or `support.ticket.get`. The left pane stays and keeps its scroll position and its loaded pages. Back and forward restore the thread. A failed load shows an error in the right pane and keeps the list.
- **No fallback without JavaScript.** The forum and support pages need JavaScript to be used, because the UI is a single-page application (section 26.3). The public forum pages also carry server-written content that a reader without JavaScript and a crawler can read (section 26.14).
- **Where.** The layout serves the support list and queue and the ticket pages in stage 5. It serves the forum lists, `/forum/following` (section 26.14) and the review queue in stage 6.

### 26.11 Drupal forum import (feature `forum`; brought forward to stage 5 for the dev test, owner 2026-12-19)

```text
ovms-server-x import-drupal-forum --config <server.toml> --from mysql://user@host:port/drupal \
    --password-file <file> --redirects <out file> [--files <dir>] [--dry-run] [--live [--pid-file <file>]]
```

It follows the rules of `import-perl` (section 18): one-shot, `SELECT` only, TLS required, password from a file, idempotent (a second run imports nothing). Run it after `import-perl`. Without `--live` the server is stopped; the command does not detect a running server (that is the operator's responsibility). With `--live` it runs while the server runs (section 26.14, live imports).

- **Categories.** The terms of the `forums` vocabulary (`taxonomy_term_data`, `taxonomy_term_hierarchy`), including containers (the `forum_containers` variable), become categories with the same tree, names, descriptions and order (`weight`). Key: `legacy_tid`.
- **Threads.** Published `forum` nodes that Drupal lists become threads, keeping `created`, `sticky` (pinned) and closed comments (locked). Key: `legacy_nid`. The category is the node's current forum (`forum` table at the node's current revision). Drupal lists a node only when it has a `taxonomy_index` row; a published forum node without one (a half-saved submission: no body, no comment statistics; 19 on the live data) is skipped and reported `not_listed`. A `taxonomy_index` row for a forum other than the node's current one is a "moved" shadow left by Drupal; it is not a thread (the topic is imported once, in its current forum), so Drupal's per-forum topic counts include those shadows and the import's do not. Unpublished nodes are skipped.
- **Edits.** A node whose `changed` is more than 60 seconds after `created` gets `edited_at` = `changed` and `edited_by` = the mapped account of the node's current revision `uid` (`node_revision`), or `NULL` when that does not map. A comment whose `changed` is more than 60 seconds after `created` gets `edited_at` = `changed` and `edited_by` = the comment author's mapped account, or `NULL`.
- **Last activity.** A thread's `last_post_at` is what Drupal shows as "Last post": the `created` of its last imported comment, or, for a topic with no imported comment, the node's `changed` (an edit of the topic counts, as in Drupal). The thread list sorts by it (section 26.2).
- **Top-level forums.** Drupal shows the forums that sit at the top level outside any container in a group headed "Forums". When the vocabulary has containers, the import creates that group as a category `Forums` (slug `forums`, `legacy_tid` NULL, position before every top-level term) and places those top-level forums under it, keeping their order. A second run finds it by slug.
- **Posts.** The node body is the first post. Published comments (`comment`, `field_data_comment_body`) follow in created order, flat. Key: `legacy_cid`. Imported posts are created reviewed (section 26.7): `reviewed_at` is set, `reviewed_by` stays `NULL` (no reviewer). A comment that replies to one other than the comment just before it opens with `> In reply to [<author>](/forum/p/<id>):`. An empty Drupal body becomes `(empty)` and is reported `body_empty`.
- **Authors.** Drupal `uid` is resolved through the Drupal user name (table `users`, column `name`) to the account whose canonical username matches. There is no username mapping and no `legacy_name` (section 25 decision 18). The account is the author only when the Drupal user's `mail` also equals the account's email (lower-cased) and that email is verified (section 31, N3). Otherwise `author_id` is `NULL`, `author_name` is the Drupal name, and the run reports `author_unmapped`. `uid` 0 is `Anonymous`.
- **Bodies.** `filtered_html` and `full_html` are converted to Markdown with `htmd`. The `nd_ckeditor` format is converted like `full_html`. `plain_text` is escaped as literal Markdown text. A Drupal file name or path that goes into a Markdown link is escaped in the link text and in the URL, so it cannot close the link or add Markdown (section 31, L19). `php_code` is never run (no forum post uses it). Links and images to Drupal files are imported, below. Files attached to nodes are added as Markdown links to the same paths, and the cutover copies those files there (section 27.1).
- **Embedded images.** Ten posts carry images inline as `data:image/...;base64,` URIs (up to 5.6 MB in one comment). Each one is decoded and stored as a forum attachment of that post (section 26.8 attachment rules: the post's author as uploader, the decoded type checked against the image allow list), and the Markdown points at the attachment instead. A URI that does not decode, or whose type is not an allowed image, is dropped and reported as `image_dropped`. No `data:` URI reaches a stored body.
- **Drupal files** (owner, 2026-12-19: one place for every file). `--files <dir>` names the Drupal public files directory (the `files/` of the Drupal tarball). A body reference to `/sites/default/files/<path>` (relative, or absolute on `openvehicles.com` / `www.openvehicles.com`, `http` or `https`; an image style derivative `styles/<style>/public/<path>` means the original `<path>`; a `?itok=` query is ignored; `..` is never followed) whose file exists becomes a forum attachment of that post, stored like every attachment (section 26.8, de-duplicated by content, the post's author as uploader). An image reference becomes `![alt](attachment:{id})`; a link becomes a link to the attachment's `files.get` URL with its text kept. The section 26.8 image rules apply (decode check, re-encode, EXIF removed); a file that is not an image is stored as `kind` `file` whatever its extension, because the import is not held to the upload allow list (it is served as a download, section 26.8 "Serving"). A reference whose file is missing, or an image that does not decode, stays as written and is reported `file_missing`. `--redirects` also maps each imported `/sites/default/files/<path>` to its `files.get` URL. In the redirect map file every path is quoted and escaped, so a name with a space or a special character stays one field (section 31, L19). Without `--files` the references stay as written. Nothing is served from a Drupal files directory after the import.
- **Size.** Imported bodies are not held to the posting limits of section 26.9 that apply to new posts. A body that is still over 1 MiB after the images are taken out is imported as is and reported as `body_large`.
- **Comment threading.** Drupal comments may reply to a comment (`pid`). The forum is flat (section 26.2), so they follow in created order. A reply to an earlier comment that is not the one before it starts with a one-line quote of that comment's author and a link to its permalink.
- **Not imported:** follows and notification settings, view counts, unpublished content, and anything outside the forum: pages and articles (the landing pages, rebuilt by hand, section 27.1) and the Drupal support tickets, which are left behind (owner, 2026-12-16). The old Drupal database export is kept for admin reference.
- **Redirects.** `--redirects` writes an Apache `RewriteMap` text file: `/node/<nid>` to the thread, `/comment/<cid>` to the post permalink, and `/forum/<tid>` to the category. The Apache `txt:` map has no quoting, so every path is percent-encoded (a space, a control character and a non-ASCII byte as `%XX`) and each line stays `key value` (section 31, L19). Apache uses it (section 27.3).
- **Output.** Counts per entity (`categories`, `threads`, `posts`, `attachments`) with `created`, `kept` and `skipped`, and the list of reports (`author_unmapped`, `unpublished`, `not_listed`, `body_empty`, `image_dropped`, `file_missing`, `body_large`). Exit codes are those of `import-perl`.

### 26.12 Forum review changes (owner review of the dev import, 2026-12-19; built in stage 5)

The owner's review of the imported forum on dev, and the review that followed it. These rules change sections 26.3 to 26.7 where they disagree; the forum pages and operations named here are built now (stage 5), ahead of the rest of stage 6.

**Posts**
- **Header.** Each post has a solid header bar (the `muted` surface, full width of the post card) holding the avatar, the author, the post number `#n` (a link to `/forum/p/{id}`), the time, the edit note, and the unread "New" mark. The body sits below on the card surface.
- **Avatar** (section 30, D15). The server serves avatars itself at `GET <ui_path>avatar/{user_id}` (operation `forum.avatar.get`, anonymous). The SHA-256 of the email, and the reader's address, never leave the server: the server fetches `gravatar.com` with `d=404` through one bounded fetcher (`gravatar_fetches_concurrent`, timeout `gravatar_timeout_seconds`) and caches the answer in RAM for `[forum] gravatar_cache_minutes` (default 60), a 404 included, within `gravatar_cache_entries` and `gravatar_cache_bytes`. `author_avatar` is that local URL, and is absent when the author has no account, no email, or `[forum] gravatar = false` (default `true`; `false` means no `author_avatar` and no fetches). It is never a gravatar.com URL or an email hash, in any JSON answer, server-rendered page or feed. The route answers `Cache-Control: public, max-age=<gravatar_cache_minutes × 60>` and never redirects. A user the reader may not see (unknown, deleted, disabled, or one who never wrote a forum post) answers `404`, with the same timing as a user that has no Gravatar. The page shows the image, and the author's initials in a circle when there is no URL or the image does not load. The Content Security Policy (section 14) has no `gravatar.com`. With `gravatar = true` the server itself makes outbound HTTPS requests to `gravatar.com` (`https://gravatar.com/avatar/<hash>?d=404&s=96`), so egress filtering must allow it. Only a Gravatar `404` (and a `200` body that is not an image) is cached; a redirect (`3xx`), a `5xx` or a transport error answers `404` and is not cached, so the next request tries again.
- **Edited.** "Edited by {name}, {time}" whenever `edited_at` is set: `edited_by` is the editor's username (the author or a moderator), `null` for an imported edit whose editor is unknown ("Edited {time}"). This replaces "edited by a moderator" of section 26.7. The import sets `edited_at` and `edited_by` (section 26.11 "Edits").
- **Who edits** (section 26.7; the window is section 26.14): the author within `edit_window_hours`, and moderators and admins at any time. Nobody else sees Edit.
- **Actions.** Reply, Edit, Hide and Report sit at the right end of a row under the body, small and quiet (ghost buttons), so they do not get in the way of reading.
- **Reply to a post.** Every post has Reply (signed-in writers). It opens the reply box at the bottom with `> In reply to [{author}](/forum/p/{id}):` and a blank line, then the cursor, the same quote line the import writes for Drupal replies, and scrolls to it. The thread's reply box stays for a plain reply.
- **Names link for admins.** For an admin, every author name with an account (`author` not `null`) in the forum and support pages links to `/admin/users/{author}`. For everyone else it is plain text.
- **Times.** Under 30 days: relative ("5 minutes ago", "3 days ago"; words, not "d"). Older: the date ("7 Dec 2026"); this year's dates omit the year. The full date and time is the `title` of the element.
- **Bare URLs** in a body (`https://...`, `http://...`, `www....`) render as links; the Drupal posts relied on this. The sanitiser rules are unchanged.

**Editor**
- The body editor is a Markdown editor with a toolbar: heading, bold, italic, strikethrough, bulleted list, numbered list, quote, code, link, image (uploads through `files.create`), and the Write and Preview tabs. Keyboard shortcuts for bold, italic and link. Text stays Markdown (no conversion), so an imported post edits losslessly. Use a maintained library (`@uiw/react-md-editor` with its own preview turned off; the Preview tab keeps using `discuss.preview`), themed with the section 15 tokens in dark and light. The editor grows with its content (minimum 8 lines).

**Lists and paging**
- **Page control.** Every forum list (category, latest, new, unread, unanswered, search) and the thread's posts use the site's page control (the one of the admin lists), not "Load more". Threads: 50 per page; posts: 25. `forum.threads.list` and `forum.search` take `page` (1-based) and answer `total`; `forum.thread.get` takes `page` or `post` (the page holding that post) and answers `page` and `total` (posts). The thread lists drop `cursor`. The page is in the URL (`?page=`), so Back works.
- **Views.** Thread lists offer: **Latest** (by last post, pinned first in a category), **New topics** (by `created_at`), **Unread** (signed in), and **Unanswered**. The tabs say what each is, with a one-line hint on hover.
- **Unread and Mark all read.** Unread lists threads with a post newer than the reader's position. The position is the thread's `last_read_post_id`, or the reader's `read_all_post_id` when that is greater (a new column of `discuss_user_settings`). **Mark all read** (`forum.read.mark_all`, optional `category`) sets `read_all_post_id` to the newest post id (all categories), or, with a category, marks each thread of that category and its sub-categories read. A reader with no `read_all_post_id` keeps section 26.6's rule for never-opened threads. This is how a moderator works through new content: Unread, read, Mark all read. The review queue (section 26.7) stays stage 6.

**Forum index**
- No tagline. Search box and New thread on one row.
- Tabs Categories | Latest | New topics | Unread (signed in) | Unanswered | Following (signed in, last) at the top; Categories is the index. Following (owner, 2026-12-21, S3) is a link to `/forum/following`, with the count of `forum.following.count` beside it (section 26.6). The same tab bar is on the category pages and on the Following page, where Following is the pressed tab (`web/src/site/forum/tabs.tsx:70-78, 114-146`). The latest-threads list under the categories is removed.
- Each top-level category is a card. A group that holds no threads of its own (a Drupal container, the import's Forums group) shows no counts in its header. Each child row shows its counts and its latest thread, and its own children as a line of small links under its name ("Vehicle Support: Nissan Leaf, Renault Twizy, ..."), so every level is reachable from the index. Nothing scrolls sideways at any width down to 360 px; long latest titles are cut with an ellipsis.
- **Latest of a category** is its thread (or a sub-category's) with the greatest `last_post_at`.

**New thread**
- The category picker shows the tree: group names as non-selectable headings, categories indented under them, by name (never the slug). A category that has children and no threads of its own is a heading. With `?c=` the category is preselected.

**Forum admin (`/forum/admin`, brought forward from stage 6, owner 2026-12-19)**
- Admins only (others: "Not found"). One page in the admin area of the site frame, also linked from the forum index for admins ("Manage forums").
- The category tree with, per row: name, slug, thread count, read-only badge, and actions Edit, Add child, Delete. Drag to reorder among siblings, or drop onto another category to make it the parent (the 4-level limit of section 26.2 is enforced; a category cannot move under its own descendant). Keyboard alternatives: Move up, Move down, and a "Parent" select in Edit.
- Create and Edit: name (title), slug (generated from the name, editable, unique in the tree), description (Markdown, the section 26.12 editor), parent, read-only.
- Delete only when the category has no threads and no children; otherwise the button is disabled with the reason. Threads are emptied with the thread's Move… control.
- Operations (contract): `forum.admin.categories.create` (`POST /api/v2/forum/admin/categories`), `forum.admin.category.update` (`PATCH /api/v2/forum/admin/categories/{id}`: any of title, slug, description, parent_id, read_only, position), `forum.admin.category.delete` (`DELETE /api/v2/forum/admin/categories/{id}`, 409 `not_empty`), `forum.admin.categories.reorder` (`POST /api/v2/forum/admin/categories/reorder`: `{parent_id, ids}` sets the order of one sibling list). Admin only (403 otherwise), Origin rule, each change one INFO line (component `discuss`). The in-memory tree is reloaded on change (section 26.7). The CLI `forum category add|list` stays.

**Reply reason**
- `ForumThreadView.can` gains `reply_blocked`: `null` when the caller can reply, else one of `sign_in`, `email_not_verified`, `account_disabled`, `muted`, `locked`, `read_only`; and `muted_until` (date-time or null). The ticket view gets the same for its reply box.

**Read-only replies**
- When the caller cannot reply, the box says why: sign in, verify your email (with a link to resend), account muted until {date}, thread locked, or read-only category.

### 26.13 Support review changes (owner review on dev, 2026-12-19; built in stage 5)

These rules change section 26.5 where they disagree.

**Opening a ticket (`/support/new`)**
- **Guidance.** Above the form, a "Before you open a ticket" panel shows the owner's text (below), rendered from Markdown bundled with the web UI (`web/src/site/support/new-ticket-help.md`), so it is edited in one file. It is open on the first visit and can be collapsed; the choice is remembered in the browser.
- **Vehicle.** The picker shows each of the caller's vehicles as `{id} — {name}` (the id alone when there is no name), with an online dot. Every place a ticket's vehicle is shown (queue, ticket header, grant panel, events) shows the same `{id} — {name}`.
- **Module summary.** When the chosen vehicle is online, the form offers "Include the module summary" (checked by default). On create, the server runs `module summary` on the vehicle as the opener (the command path of section 8.4, the opener's own rights, a 20 second timeout) and appends the output to the first post as a fenced code block headed "Module summary ({time})". Output that does not fit the 32 KiB body is attached as `module-summary.txt` instead, with a line saying so. A vehicle that does not answer, or refuses, still gets its ticket; the post then says "Module summary: not available ({reason})". `support.tickets.create` gains `module_summary` (boolean, default false); its answer reports `module_summary` as `included`, `attached`, `unavailable` or `not_requested`. The page shows "Fetching the module summary…" while it waits.
- **Access for support, at opening.** With a vehicle chosen, the form offers "Let the support engineer access this vehicle": no (default), read, or read and command; for 24 hours, 48 hours or 7 days. The ticket stores the offer (`support_access_perms`, `support_access_hours`). When the ticket gets an assignee (now or later), the server creates the grant for that assignee from that moment for the chosen hours, with `ticket_id` set, as the grant panel would. Reassignment moves it (section 30, D9): the grant expires at the time of the offer plus the chosen hours, whoever holds it. The old grant is revoked and a new one is made for the new assignee for the remaining time only, taken from the ticket's grant history; with under one hour left no grant is made. The new grant mails the new assignee under the grant mail cap of section 8.4 (D21). A longer grant needs a new offer from the opener, and an offer is refused on a closed ticket (`409` `conflict`, D10). Closing revokes it. The grant panel on the ticket stays, so the opener can change, add or revoke access later; changing the offer there updates the stored offer.
- **Guidance text** (owner's words; the module summary paragraph is adjusted for the option above):

> When raising a support ticket, please help us to help you.
>
> If your vehicle is online, tick **Include the module summary** below and we will fetch it from the module for you. Otherwise, from the module's shell (USB terminal, web interface, App, or SSH), please type `module summary` and copy-and-paste the output into the ticket.
>
> We can't provide much vehicle-specific support here (as there are so many vehicle types supported, and we don't have them all ourselves). Only issues related to the module, modem, firmware, etc. For vehicle-specific support, please ask in the [forums](/forum), or the developer mailing list.
>
> The user guide is here: <https://docs.openvehicles.com/en/latest/userguide/index.html>
>
> It is important that you update your firmware on a regular basis. Please make sure you are running the latest firmware before reporting an issue. The simplest way to update the module firmware is to connect it as a wifi client, and then use the web interface Config / Firmware / Flash-from-Web; that will show you the version you are running, as well as the version available for update. One click on 'Flash now' and the update will be downloaded and installed. Alternatively, you can download the firmware update to a file named `ovms3.bin` in the root directory of a FAT formatted SD CARD and insert the card into the module's slot - the new firmware will be updated automatically and the file renamed `ovms3.done` to signify completion. The latest version 3.x firmware can be manually downloaded from here: <http://api.openvehicles.com/firmware/ota/v3.1/main/ovms3.bin>
>
> If you do experience a problem, or need assistance, please start by talking to other OVMS users/developers in your area. If you still can't solve the issue, then create a support ticket here. But note that it is unlikely that we can help much with connection/data issues unless you are using this api.openvehicles.com server (as we need remote access to your module to diagnose and assist with such issues).
>
> Software issues can be reported directly to the project GitHub issue tracker here: <https://github.com/openvehicles/Open-Vehicle-Monitoring-System-3/issues>

**Pages**
- **One support page.** `/support` has tabs **My tickets** (everyone: the tickets the caller opened) and, for support engineers and admins, **Queue** (all tickets, with the filters of section 26.5) and **Assigned to me**. The default tab is Queue for engineers and My tickets for everyone else. There is no other support landing page.
- **Status words.** The stored statuses stay `open`, `answered`, `closed`. They are shown as: `open` "Waiting for support"; `answered` "Waiting for you" to the opener and "Waiting for the user" to engineers; `closed` "Closed". The filters use the same words.
- **Assignment.** The ticket header has one "Assignee" control for engineers: a select of Unassigned, the support engineers by name, with the caller first as "Me ({name})". There is no "Take" button. The event post reads "{by} assigned the ticket to {assignee}" (or "…unassigned the ticket").
- **Request access** stays for the assignee when no access was offered or it has expired.
- **Editor.** The ticket editors are the Markdown editor of section 26.12.

**Mail**
- Ticket mail is as section 26.6: the other side is mailed. A person who is both the opener and the assignee gets no mail for their own posts. The dev check uses two accounts.


**Module summary on tickets (owner, 2026-12-20; replaces the module summary rules above)**
- Summaries belong to the vehicle (section 8.6). A ticket links them; it does not own them.
- **Vehicle online:** "Include the module summary" is shown and **checked by default**. On create the server sends `module summary` as before (20 s); the answer is captured by section 8.6 like any other (interface `ticket`), and the ticket's first post gets one line: "Module summary: [{time}](/vehicles/{id}?tab=summaries&summary={sid})" (the link opens it on the vehicle page). No output is copied into the post. On no answer: "Module summary: not available ({reason})".
- **Vehicle offline:** the form says "Your module is offline. Run `module summary` in the module's shell and upload the output here." with an **Upload module summary** control (file or paste, the section 8.6 upload rules). On create the upload is stored with the vehicle (source `upload`, interface `ticket`) and the first post gets the same link line.
- The ticket view shows a **Module summaries** link for the vehicle to anyone who may read them (owner, admins, the grantee).
- `support.tickets.create` takes `module_summary` (boolean, default true when the vehicle is online) and `module_summary_upload` (string or null); the answer's `module_summary` is `included` (now meaning stored and linked), `unavailable` or `not_requested`, plus `module_summary_id` (or null). `attached` is gone.


**Moderation built now (owner, 2026-12-20: "Do moderator review queue now")**
The section 26.7 rules for the review queue, reports, mute and delete as spammer are built in stage 5. Contract:
- `forum.review.next` `GET /api/v2/forum/review/next?after={post_id}` (moderators and admins): the oldest visible forum post with `reviewed_at` unset and id > `after` (default 0), as `{post, thread: {id, title, slug, category}, previous: post or null, remaining}`; `{post: null, remaining: 0}` when the queue is empty. `post` is the normal `ForumPost` (with `body` Markdown and `html`).
- `forum.review.mark` `POST /api/v2/forum/review/{post_id}` (moderators and admins) -> 204; sets `reviewed_by`, `reviewed_at`. Idempotent. Not logged.
- `forum.post.moderate` and `forum.thread.moderate` mark the post (for a thread: its first post) reviewed as well, as section 26.7 says for every review action except edit.
- `forum.user.mute` `POST /api/v2/forum/users/{username}/mute` body `{until: date-time | null}` (null unmutes) -> 204; one INFO line. Moderators cannot mute moderators or admins (403).
- `forum.user.spam_preview` `GET /api/v2/forum/users/{username}/spam` -> `{threads, posts, tickets?}` counts for the confirmation (`tickets` only for a support engineer or an admin, section 30, D13); `forum.user.spam` `POST` same path body `{confirm: true}` -> 204: section 26.7 "Delete as spammer" (disable, close sessions, delete forum threads and posts, report to StopForumSpam when configured, then the normal account deletion). `409` `ask_admin` when the preconditions of section 26.7 are not met (D12). The preview does not check them. Admins and moderators; never on a moderator or admin (403). Each step logged as one INFO line.
- `forum.reports.list` `GET /api/v2/forum/reports?status=open|resolved` (moderators and admins) -> `{items: [{id, post, thread, reporter, reason, created_at, resolved_by, resolved_at}]}` oldest first, paged with `page`/`total` (section 26.12 lists); `forum.report.resolve` `POST /api/v2/forum/reports/{id}/resolve` -> 204.
- `forum.mod.counts` `GET /api/v2/forum/mod/counts` -> `{review, reports}` for the header badge (moderators and admins).
- Posts by moderators and admins, event posts, imported posts and ticket posts are created reviewed (as 26.7).
- **Pages.** `/forum/mod` (moderators and admins): tabs **Review** (`/forum/mod/review`) and **Reports**. Review shows one post at a time: thread title and category, the previous post (muted), the post, its author (link, join date, post count), and the actions OK and next, Hide, Edit, Lock thread, Mute author (1 day / 1 week / 1 month / forever), Delete as spammer (confirmation with the counts). Keyboard: `j` or Enter = OK and next. Every action except Edit marks and moves on. Reports lists open reports with Resolve, Hide post, and a link to the post. The forum header (moderators) shows "Moderation" with the two counts.

### 26.14 Stage 6 changes (owner decisions 2026-12-20)

These rules change sections 4, 7.3, 7.5, 8.4, 12, 14 and 26.2 to 26.10 where they disagree, and each of those places says so. Section 29 lists the decisions. The operations are in `http-v2.openapi.yaml`. Until a round serves an operation, its id is in the `PLANNED` list of the guard test (section 17). Every new response member is optional, so a client of stage 5 keeps working. Migrations 0016 and 0017 are in the core store, on both engines (section 10).

**Edit and delete (forum posts and ticket posts alike)**

- **Window.** `[limits] edit_window_hours` (default 24; `0` = no limit; hot-reloads). The author of a post can edit it or delete it within that many hours of its `created_at`. After that the answer is `403` `edit_window_closed`, and the web UI hides Edit and Delete from the author. The window counts from `created_at`, not from the last edit, so editing does not extend it. The window arithmetic saturates, so a very large configured value cannot overflow (section 31, I3).
- **Edit checks** (section 30, D14; section 31, N6, N10, N11): the full create checks and the review reset of section 26.7 apply to every edit, forum and ticket alike, and an edit counts toward the create rate. A delete needs only an enabled account. An edit is checked in full first (body, title rules, attachments, window, lock, rate) and then stored in one transaction. An edit that is refused stores nothing: no body, no revision, no edited marker, no attachment. A ticket edit uses the create validator (CRLF and length rules of section 26.4).
- **Moderators.** In the forum, moderators and admins can edit or delete any post at any time. For tickets, support engineers and admins can. A moderator who is not a support engineer still gets `404` on a ticket (section 26.5), also on `forum.post.moderate`, `restore` included (section 31, N1).
- **Event posts** (tickets) cannot be edited or deleted: `409` `conflict`.
- **A deleted post cannot be edited**: `404`, for every caller. A moderator restores it first (below).
- **Locked thread, read-only category.** They refuse the author's edit and delete (`409` `thread_locked`, `category_read_only`) and not the moderator's, as section 26.7 says of edits.
- **Check order.** For an edit: visibility (`404`), then event post (`409`), then deleted post (`404`), then the role and the window (`403`), then the lock (`409`). For a delete (`forum.post.delete`, `support.post.delete`; section 31, I3): visibility, then event post, then the role (`403`), then the window (`403`), then the lock (`409`), and last an already deleted post answers `204`. A delete has no deleted-post `404`.
- **No change, no revision.** An edit whose body equals the stored body and that adds no attachment answers `200` with the post and stores nothing.
- **Section 26.7.** The Edit rule ("at any time") and the Delete rule ("hides the post"; "a thread starter cannot delete a thread that has replies") are replaced by this section. The `thread_has_replies` code is no longer returned by any operation; it stays in the problem code list.

**Revisions**

- **Table.** `discuss_post_revisions` (migration 0016): `id`, `post_id` (FK to `discuss_posts`, `ON DELETE CASCADE`), `body` (the Markdown before the edit), `edited_by` (nullable user id, `ON DELETE SET NULL`), `editor_name`, `edited_at`. Index (`post_id`, `id`).
- **Every edit** stores one row with the old body, then updates the post: `body`, `edited_at`, `edited_by`. Both steps, and the attachments of the edit, are one transaction, after the whole edit has been checked (section 31, N6). The transaction also stops two edits from storing the same revision twice.
- **Revision cap** (section 31, N10). A post keeps at most `[forum] revisions_per_post` revisions (default 50; hot-reloads). The first revision (the original text) is kept; when a new one would go over the cap, the oldest revision after the first is dropped in the same transaction. The row's `edited_by` and `editor_name` name the editor, and `edited_at` is the time of the edit.
- **What readers see.** Everyone who can see the post sees `edited_at`, `edited_by` (the editor's username, section 26.12) and `edited_by_role`: `author`, `moderator` or `support`. A post edited by someone other than its author shows "edited by a moderator" (tickets: "edited by support"). An imported edit has `edited_by_role` `null` when its editor is unknown.
- **Who lists the revisions.** In the forum: the author, moderators and admins. For tickets: the author, support engineers and admins. A caller who may see the post but not its revisions gets `404`. The post carries `revision_count` only for callers who may list them.
- **Purge.** Revisions are deleted with their post (the cascade of the admin purge path, section 26.7), and with the content purge of a soft-deleted post (below). A removed account's revisions keep their row and show `deleted user` (section 9.1).

**Soft delete**

- **Columns.** Migration 0016 adds `deleted_at` (nullable) and `deleted_by` (nullable user id, `ON DELETE SET NULL`) to `discuss_posts` and to `discuss_threads`. A delete sets them. The row stays: the tombstone is never removed by the content purge. The admin purge path of section 26.7 removes it.
- **Content purge** (owner, 2026-12-22). A purge sweep empties a soft-deleted post, a forum post and a ticket post alike, once `deleted_at` is older than `[limits] deleted_content_days` (default 30; `0` = off; read on every pass, so it hot-reloads). The post's `body` becomes empty, its `discuss_post_revisions` rows and its `discuss_attachments` rows are deleted, and a file whose last attachment row goes is deleted from disk (section 26.8). The tombstone stays, with `deleted_at`, `deleted_by` and the text the read path shows, so a purged post reads like a fresh tombstone. Each emptied post gets `purged_at` (UTC ms; migration 0020), which keeps the next pass from selecting it again. A post that is not itself deleted is not purged, also when its thread is deleted. The sweep runs in the hourly retention task, beside the unverified-account sweep (section 9.1), only in a `forum` or `support` build. A pass takes at most 200 posts, the oldest delete first, in one transaction, and writes one INFO line, component `store`, `deleted-content purge removed <n> post(s), <n> attachment(s), <n> file(s)`, only when it removed something. Restoring a purged post (Restore, below) gives an empty body and keeps `purged_at`.
- **No visible post follows.** When no visible post follows the deleted post in its thread, readers do not see it at all.
- **A visible post follows.** A tombstone stays in its place. It has no body and no attachments, and it shows the text "Post deleted by its author" or "Post removed by a moderator" (tickets: "Post removed by support") with the time. The post object has `deleted` `true`, `deleted_at`, `deleted_by_role`, `html` `null` and an empty `attachments`.
- **What counts as visible.** A post that is not hidden and not deleted. Event posts do not count, for this rule and for the first-post rule below.
- **Attachments.** An attachment of a deleted post answers `404` from `files.get` to everyone except moderators and admins (tickets: support engineers and admins). For tickets this holds for the opener too: an attachment of a deleted ticket post, or of a deleted ticket, is visible only to support engineers and admins (section 31, N7).
- **First post of a thread.** When no other author's visible post exists in the thread, deleting the first post deletes the whole thread: its `deleted_at` is set, it leaves every list, feed, sitemap and search, and its URL shows "Not found" (status `404`, see Server-side rendering below). Otherwise the first post becomes a tombstone, and the thread and its title stay. When the first post is already deleted and the last visible post of that thread is then deleted, the thread is deleted as well, so an empty thread is never listed (section 31, L4).
- **Whole ticket.** Deleting a whole ticket first closes it, so its grants are revoked as in section 26.5. It then leaves the opener's lists, and every ticket operation (read, reply, edit, delete, revisions, attachment) answers `404` to the opener (section 31, N7). Support engineers and admins still see it, greyed, with a "deleted" badge. A ticket post delete closes the ticket only when the ticket is really deleted, not when only a tombstone remains (section 31, L6).
- **Moderator view.** Moderators and admins see a deleted post greyed, with its body and a "deleted" badge. Support engineers and admins see a deleted ticket post the same way.
- **Restore.** `forum.post.moderate` takes the new action `restore`, which clears `deleted_at` and `deleted_by`. Restoring the first post of a deleted thread also clears the thread's `deleted_at`. Restore is allowed after the author's window, and it is logged as any moderator action. Restoring a post whose content was purged (above) gives an empty body. Ticket posts have no restore in this version. The operation reads the post through the `forum_post(id)` accessor (section 30, D1), so a ticket post answers `404` to `restore`, `hide` and `unhide` and stays deleted (section 31, N1).
- **Search and counts.** A deleted post is not in forum search, and neither is a post of a deleted thread. `post_count` of a thread counts visible posts and tombstones. A deleted post that is not shown (nothing visible follows it) does not count. The stored count is recomputed in the same transaction as every delete, restore and hide.
- **Log.** A moderator's edit or delete is one INFO line, component `discuss`, as the Record rule of section 26.7. An author's own edit or delete is logged at DEBUG at most.

**Operations (edit and delete)**

- `forum.post.update` (`PATCH /api/v2/forum/posts/{post_id}`) and `support.post.update` (`PATCH /api/v2/support/posts/{post_id}`). The body is `{body, attachments?}` as for the create operations. The answer is `200` with the post object.
- `forum.post.delete` (`DELETE /api/v2/forum/posts/{post_id}`) and `support.post.delete` (`DELETE /api/v2/support/posts/{post_id}`). The answer is `204`. Deleting a post that is already deleted answers `204` and changes nothing, but only for a caller who may delete it: the permission check comes first (section 31, I3).
- `forum.post.revisions.list` (`GET /api/v2/forum/posts/{post_id}/revisions`, `x-feature: forum`) and `support.post.revisions.list` (`GET /api/v2/support/posts/{post_id}/revisions`, `x-feature: support`). Newest first, 20 per page: `limit` (1 to 20, default 20) and `cursor` page to older rows, and the answer has `next_cursor` (`null` on the last page) (section 31, N10). Each item is `{id, body, html, editor_name, edited_at}`. A caller with no sign-in gets `401`.
- **Errors.** `400` `validation`, `401`, `403` (`forbidden`, `edit_window_closed`, `email_not_verified`, `account_disabled`, `muted`), `404`, `409` (`conflict`, `thread_locked`, `category_read_only`), `413`, `415`, `429`, `503`. `edit_window_closed` is a new problem code.
- **Post object.** It gains the optional members `deleted` (boolean), `deleted_at`, `deleted_by_role` (`author`, `moderator` or `support`), `edited_by_role` (`author`, `moderator` or `support`), `revision_count` (only for callers who may list revisions) and `can: {edit, delete}` (and the optional `delete_thread` inside it, below). `can.edit` is true when the caller may edit the post now (for a ticket post too, with the live `[limits] edit_window_hours`, not the 24 hour default; section 31, L6): the author inside the window, or a moderator, in a post that is neither an event post nor deleted, and not in a locked thread for the author. `can.delete` follows the same rule. `can.delete_thread` (boolean, optional) is true when deleting this post would delete the whole thread or ticket under the rules of this section for this caller now (the first-post rule and the whole-ticket rule above). The web confirm text uses it and does not guess. A thread view keeps its own `can` object (reply, moderate); the `can` of a post is a separate member of the post.
- **Thread object.** A moderator's or an admin's view of a deleted thread has `deleted` `true` on the thread object (optional member).

**Category follow, mail and the Following page**

- **Operations.** `forum.category.follow` (`POST /api/v2/forum/categories/{category_id}/follow`), `forum.category.unfollow` (`DELETE`, same path) and `forum.category.seen` (`POST /api/v2/forum/categories/{category_id}/seen`). All are `x-feature: forum`, need a sign-in, and answer `204`. An unknown category is `404`. Follow and unfollow are idempotent. Following a category sets `seen_at` to now. `seen` sets `seen_at` of the caller's follow of that category to now, and changes nothing when the caller does not follow it. The category page calls `seen` after it loads the first page, which is the read-mark rule of section 26.6 for categories.
- **`forum.categories.list`** reads the tree with one grouped query and caches it for 10 s (section 30, E8). For a signed-in caller each item carries `following` (boolean; it is already in the contract) and `new_thread_count`, only when `following` is true: the visible threads created in that category (not its sub-categories) after the caller's `seen_at`. The count is capped at 99. The page shows the value 99 as "99+".
- **`forum.threads.list`, `view=following`.** Threads of the caller's follows with unread posts come first, then the others. Each group is newest `last_post_at` first. There are 50 per page. The list pages with `page` and answers `total`, as every thread list (section 26.12); the two groups are one sequence, so a page can hold the end of the first group and the start of the second. Each row carries `unread` (already returned) and `first_unread_post_id`, which is new and is returned in this view only (`null` when `unread` is not above 0).
- **Settings.** `forum.settings.get` is a read and has no `Origin` check, so a cookie `GET` without `Origin` is answered (section 31, L12); `forum.settings.update` keeps the check. `forum.settings.get` and `forum.settings.update` carry `category_mail`: `immediate` (default), `digest` or `off`. A value outside these is `400` `validation` with pointer `/category_mail`. `forum_mail` `false` turns every forum mail off, category mail included.
- **Migration 0017.** `discuss_follows.seen_at` (nullable, used by category rows). `discuss_user_settings.category_mail` (text, default `immediate`), `digest_sent_at` (nullable), `category_mail_day` (integer `yyyymmdd`, nullable) and `category_mail_count` (integer, default 0). New table `discuss_category_queue`: `user_id` (FK to users, `ON DELETE CASCADE`), `thread_id` (FK to `discuss_threads`, `ON DELETE CASCADE`), `queued_at`; primary key (`user_id`, `thread_id`).
- **Mail rule.** A new forum thread (not imported, not hidden, not deleted) concerns each user who follows its category itself (not a parent category), is not the thread's author, has `forum_mail` on, and is enabled with a verified email.
  - **Hold for review** (section 31, N4). A thread whose author has no reviewed post yet (the rule of section 26.8, E12), or whose account is younger than `[limits] new_account_hours`, is not mailed when it is created, and is not queued for the digest. It is mailed, or queued, when a moderator reviews it (section 26.7), by the rules below. A thread that a moderator hides or deletes before that is never mailed. The release runs when a moderator marks the thread's first post reviewed (`forum.review.mark`); the hold survives a restart. If the author stops following the thread before the review, the thread is not mailed. The hold marker is internal and not part of the API.
  - **Fan-out.** The mailing runs in a background task, not inside the poster's request, so a client that disconnects cannot stop it part-way. Each mail is a job of the bulk class of section 11.
  - `immediate`: one mail now. The subject is "New topic in <category>: <title>". The body has the author, the first 500 characters of the Markdown source as text, and the link to the thread.
  - The cap: a user who already got `[limits] category_mails_per_day` (default 20; hot-reloads) category mails that UTC day gets the thread queued in `discuss_category_queue` instead. The day and the count are `category_mail_day` and `category_mail_count`; a new UTC day resets the count. A digest does not count toward the cap. The cap is charged only for a mail that is sent: a job that is dropped, or that fails, does not use it (section 31, N4, L8).
  - `digest`: the thread is queued.
  - `off`: nothing.
- **Digest.** The sweeper (every hour and at startup, as the ticket sweep of section 26.5) sends the digest to each user with queued rows once a day. A digest is due when the time is at or after `[forum] digest_hour_utc` (default 6, 0 to 23) of the current UTC day, and `digest_sent_at` is empty or earlier than that moment. The digest lists the threads grouped by category, with title, author and link, at most 100, then "and N more". It deletes the user's rows and sets `digest_sent_at`. A queued thread that was deleted or hidden meanwhile is dropped, and the digest and the category mail never name a deleted thread, its title or its author (section 31, L5). A user whose `category_mail` is `off`, or whose `forum_mail` is off, or who no longer follows the category of a queued thread, gets no mail for those rows, and the rows are deleted. A day with nothing queued sends nothing. The state is in the database (decision O3 of section 29), so a restart neither sends a digest twice nor loses one.
- **Delivery.** All of it goes through the bulk class of the mail queue of section 11 (section 31, N4): `[limits] bulk_mail_queue` jobs, sent at `bulk_mails_per_minute`, 20 per recipient per minute. It never evicts an alert, a ticket mail or an account mail. The HTML of a category mail escapes the author name and every link, as the digest does (section 31, L9). Rows are deleted when the digest job is accepted into the queue. A job that the full queue then drops is counted and logged as every notification mail (section 11).
- **Unsubscribe.** Each category mail carries `List-Unsubscribe` and `List-Unsubscribe-Post: List-Unsubscribe=One-Click` (RFC 8058). The signed URL unfollows the **category**. The token of section 26.6 names a category as well as a thread: the same key and the same 365-day expiry, and a token for a thread is not valid for a category. The confirm page at `/discuss/unsubscribe` names the category. The digest has no category of its own: it carries `List-Unsubscribe`, `List-Unsubscribe-Post` and a link to `/forum/settings`, and its signed URL sets `category_mail` to `off` for the recipient (section 31, L10). The one-click `POST` reads the token from the query when the body has none (section 26.6, N5).
- **Following page.** `/forum/following` (signed in, `noindex`) has two cards. **Threads** is the list above, 50 per page. **Categories** lists each followed category with `new_thread_count` and an Unfollow button (`forum.category.unfollow`). The page uses the split view of section 26.10 and the same tab bar as the forum index (section 26.12). The Following tab shows the count of `forum.following.count`, as section 26.6 says; the top bar no longer has a Following item (section 15.1).
- **Category page.** It has a Follow or Unfollow button for a signed-in reader (`forum.category.follow`, `forum.category.unfollow`).

**RSS, sitemap and robots (server routes, not React pages)**

- **Feeds** are RSS 2.0, `Content-Type: application/rss+xml; charset=utf-8`:

  | Path | Operation | Items |
  | :-- | :-- | :-- |
  | `/forum/rss.xml` | `forum.feed.site` | The newest 50 visible threads of all categories, by `created_at` |
  | `/forum/c/{slug}/rss.xml` | `forum.feed.category` | The newest 50 threads of that category only (not its sub-categories) |
  | `/forum/t/{id}/rss.xml` | `forum.feed.thread` | The newest 50 visible posts of that thread; tombstones are left out |

  A slug has no `.`, so `/forum/t/{id}/rss.xml` never names a thread page.
- **Item.** `title` is the thread title; for a post of the thread feed it is "Re: <title>". `link` and `guid` are `public_url` plus the thread path `/forum/t/{id}/{slug}`, and for a post `?post={post_id}` is added. `dc:creator` is the author name. `pubDate` is RFC 822. `description` is the rendered, sanitised HTML, as CDATA or escaped. In the site and category feeds an item shows the first visible post of the thread, with its own author, so a deleted first post never shows a reply as the thread text under the thread author's name (section 31, L3). The XML escape drops U+FFFE and U+FFFF (section 31, I1). The channel has `title` (the same text as the page title), `link`, `description` and `lastBuildDate`.
- **What never appears.** Hidden content, deleted content and ticket content. An unknown or hidden category or thread is `404` (`not_found`). A category or thread feed answers the same with and without a credential.
- **Cache.** The server keeps each feed in memory for 5 minutes, per URL, and answers `Cache-Control: public, max-age=300`. The cache holds at most 1,000 URLs and at most `[forum] feed_cache_bytes` bytes (default 33554432; section 31, L2); a URL that answers `404` is not cached. A cache has no unbounded growth (section 14). One request fills an empty entry while concurrent requests for the same feed wait for it (single flight), so a cold cache costs one render (section 31, N8).
- **Removed posts stay for a while** (section 31, N9, owner decision B). Hiding, unhiding, deleting, restoring or moving a post or thread does not clear the feed or sitemap cache. A removed post or thread can stay in the feeds and the sitemap for up to about 10 minutes: 5 minutes in the server cache, and up to 5 more under `max-age=300` (longer behind a CDN). `SIGHUP` and `server.reload` still clear the caches.
- **Feature.** The feed operations carry `x-feature: forum`. A build without it answers `404` `not_found`.
- **Page heads.** The forum index, category and thread pages carry `<link rel="alternate" type="application/rss+xml">` for their feed. The server writes it (below).
- **`/sitemap.xml`** (every build; `Content-Type: application/xml`). In a `site` build it lists the landing pages under `[http] ui_path` like every link the server builds to a UI page (section 15): `/`, `/aboutus`, `/buy`, `/certificates`, `/developers`, `/privacypolicy` and `/users` at the root, `/app/`, `/app/aboutus`, … under `ui_path = "/app/"`; a build without `site` lists none of them (owner, 2026-12-21, S1; `crates/ovms-http/src/site.rs:563-567`). In a forum build it also lists `/forum`, every category and every visible thread. A thread has `lastmod` = `last_post_at`, as W3C datetime in UTC. Threads are in `id` order. A hidden thread, a deleted thread and a ticket are never listed.
- **Index.** With more than 50,000 URLs `/sitemap.xml` is a sitemap index that points to `/sitemap-{n}.xml` (n from 1), each with at most 50,000 URLs. Below that size `/sitemap-{n}.xml` answers `404`, and so does an `n` out of range. The server builds the index once per cache period and answers an out-of-range `n` from it, with no scan of threads or categories (section 31, N8). The operations are `site.sitemap` and `site.sitemap.part`. The server caches a sitemap for 5 minutes (bounded to one entry per part, at most 1,000) and answers `Cache-Control: public, max-age=300`.
- **`/robots.txt`** (every build; `Content-Type: text/plain`; operation `site.robots`). It has `User-agent: *`, then `Disallow:` for `/api/`, `/support` and `/discuss/`, and, in a forum build, for `/forum/search`, `/forum/new`, `/forum/settings`, `/forum/following`, `/forum/mod` and `/forum/admin`. The last line is `Sitemap: <public_url>/sitemap.xml`. Without `[http] public_url` the Sitemap line is omitted and the file is still served.
- **`public_url`.** Absolute URLs in feeds and sitemaps use `[http] public_url`. Without it the feed and sitemap routes answer `404` `not_found`. No new startup WARN is added for this: the existing WARN of section 26.6 for discussion mail is the only one.
- **Method and credentials.** The routes answer `GET` and `HEAD`, need no credential and ignore a session cookie. They send `GET` and `HEAD` only, so there is no `Origin` rule. An `Authorization` header is ignored, so an API key is not refused (section 8.4). They are not callable over WebSocket and not subscribable.
- **Apache.** The proxy forwards these paths to the server (section 27.3); it does not serve its own `robots.txt` or `sitemap.xml`.

**Server-side rendering of public forum pages**

- **Paths.** For `GET` of `/forum`, `/forum/latest`, `/forum/unanswered`, `/forum/c/{slug}` and `/forum/t/{id}/{slug}` (with `?page=` or `?post=`; section 26.12 lists by `page`), the server serves the web UI's index page with these changes made by the server. This replaces the "client-rendered for now" rule of section 26.3. It needs the `forum` feature; a default build serves the plain index page as before. The landing pages get their `<title>` and description only in a `site` build (section 15.1).
- **Page parameter** (section 31, L1). `?page=` must be a whole number from 1. A malformed value (`0`, a negative number, text) answers `400` and not `503`, with the plain index page and `<meta name="robots" content="noindex">`. A page past the last one answers `404` with the same `noindex` and no self canonical link.
- **Head.** `<title>` is the thread title, the category title, or "Forums", followed by " – Open Vehicles". `<meta name="description">` is the first 160 characters of the first post's text (the plain text of its rendered HTML, spaces collapsed) for a thread, the category description (as text) for a category, and a fixed sentence for the index and the lists. `<link rel="canonical">` is `public_url` plus the canonical path with the canonical slug, and `?page=n` for a page above 1. Open Graph tags: `og:title`, `og:description`, `og:url`, and `og:type` (`article` for a thread, `website` otherwise). The RSS `<link rel="alternate">` is on the index, category and thread pages. Every inserted value is HTML-escaped.
- **Body.** Inside the root element the server writes plain semantic HTML: `<main>`, `<h1>`, and a list of threads with links, or the posts as `<article>` with the author, `<time datetime>` and the rendered post HTML. Pagination is `<a rel="next">` and `<a rel="prev">`. The markup uses the site's CSS class names for the main blocks.
- **Embedded data.** The same data the page would fetch is embedded once as `<script type="application/json" id="ovms-ssr">`, with the shape `{"path": "<request path and query>", "ops": {"<operationId>": {"params": {...}, "result": <the answer for an anonymous reader>}}}`. `params` is exactly what the page sends to that operation. The JSON is escaped for a script context: `<`, `>`, `&`, U+2028 and U+2029 are written as `\u003c`, `\u003e`, `\u0026`, `\u2028` and `\u2029`. The script is data, not code, so the Content Security Policy of section 14 is unchanged.
- **Start of the SPA.** The SPA reads the block once, uses each `result` as the first answer of the operation with equal params (so there is no second fetch for an anonymous visitor), deletes the element, and renders with `createRoot` over the root element, which replaces the server markup. A signed-in visitor gets the same anonymous content in the block. The SPA draws it, then fetches the operation once with the visitor's credential, which refreshes the per-user parts (unread, `can`, following, `body`). No per-user data is ever in the block.
- **Who gets it.** Every visitor, never chosen by `User-Agent`. A hidden, deleted or unknown thread or category, and a ticket id on a forum URL, get the plain index page with status `404` and `<meta name="robots" content="noindex">`. Ticket pages and every `noindex` path of section 26.3 get no rendering. If the store read fails, the server serves the plain index page with status `503`.
- **Landing pages.** `/`, `/aboutus`, `/buy`, `/certificates`, `/developers`, `/privacypolicy` and `/users` get a `<title>` and a `<meta name="description">` only, with no content render. The text is one fixed English pair per path, held in the server code.
- **Cache.** The server renders from the same store reads the operations use. It caches nothing beyond the existing render cache of section 26.4 and the 10 s category query of `forum.categories.list`, which also serves the server-rendered category and list pages (section 31, N8, E8). SSR pages answer `Cache-Control: no-cache`. Every other path keeps the plain index page.

**Notification history**

- **Writing.** When `[history] backend` is not `none` and `[history] notification_days` is above 0, every delivered notification is written to the history store as a record of type `*-Log-Notification` (the `*` is literal, as in `*-OVM-Utilisation`). This covers MP `P`, MQTT `notify/{info,alert,error}` and `vehicle.notify.send`. A notification that the `DMC:` rule of section 7.3 drops is not delivered and is not stored. (Perl stored it, `Push.pm:79-86`; this follows the owner's wording, decision O2 of section 29.)
- **Record.** `record_number` comes from a per-process counter that runs 0 to 65535 and then wraps (Perl, `Push.pm:81-82`). `data` is `<letter>,<text>` with `A` for alert, `I` for info and `E` for error. The text is the prepared text of section 7.3, after the VECE expansion. The lifetime is `notification_days` × 86400 seconds, clamped by `history.max_lifetime_days` like any record. The subtype goes in its own column (section 33.7).
- **Writer.** The write goes through the existing `H` write queue and its writers (section 7.5). It is bounded and never blocks the publish path. A full queue drops the row and counts it in `records_dropped`; the notification is still delivered. `notification_days` hot-reloads and applies to the next notification. `0` turns the writing off; rows already stored stay until they expire.
- **`vehicle.notifications.list`.** With a history backend it reads these records, newest first. `limit` (default 50, maximum 200) and `cursor` page to older rows. `q` is an optional case-insensitive substring of the text. `type` is an optional `info`, `alert` or `error`. Imported Perl rows of the type appear the same way. A row whose data does not start with a letter and a comma is shown as `info`, with the whole data as its text. The id of a stored notification is `<unix seconds>-<record_number>`, so the live `add` row and the stored row have the same id. The `subtype` member is present when the row has one (section 33.7).
- **Live updates.** As a subscription, new notifications still arrive as `add`. The snapshot is the newest page. The subscription takes no `limit` and no `cursor`, as section 8.4 says of every subscription; `q` and `type` are for REST and WebSocket calls.
- **No history backend.** With `backend = "none"` the operation answers the last 50 notifications held in memory, newest first, and `q` and `type` filter those rows. The answer carries `persisted: false`. This is a new optional member of the list; it is `true` otherwise. With `none`, a notification that leaves the in-memory window is removed with `delete`, as before.
- **Order.** The operation answered oldest first in stage 5. It answers newest first from stage 6, with and without a backend. The web UI is its only client.
- **APIs.** The v1 and v2 history APIs return these rows like any other type (Perl parity). Grantees and the public viewer of `DEMO` keep `vehicle.notifications.list` in their read set (sections 8.4 and 16).
- **Retention and deletion.** The hourly sweep of section 7.5 deletes expired rows. Deleting a vehicle deletes its notification rows.

**Following count**

- `forum.following.count` (`GET /api/v2/forum/following/count`, `x-feature: forum`, `x-access: read`). A caller with no sign-in gets `401`. The answer is `{"threads": <int>, "categories": <int>}`: `threads` is the number of followed threads with unread posts above 0, and `categories` is the number of followed categories with `new_thread_count` above 0 (the count rule of `forum.categories.list` above, without the cap of 99). Both counts leave out deleted threads and deleted posts, with the same filters as the Following page (section 31, L7). It is rate limited as the other forum reads. The header "Following" uses it (section 26.6).

**Live imports (owner, 2026-12-20)**

The cutover downtime moves only the owners and the cars. The history and the forum are imported while production is live. Section 18 and section 26.11 give the base rules; these add the live modes. The cutover runbook (`docs/deploy/cutover.md`) phase 2 gives the commands.

- **`import-perl --history-only`.** It imports only the Perl `ovms_historicalmessages` rows into the history store. It is safe while the server runs. It never writes to the core store and runs no core migration: it only reads the vehicle mapping from it, from the vehicles that an earlier full run (without `--history`) imported. The first-owner rule of the history import (section 18) uses the Perl `ovms_cars` table, as the full run does.
  - **Batches.** It writes batches of at most 1000 rows and pauses between batches for `--batch-pause-ms` milliseconds (default 50).
  - **Idempotent.** A re-run, or a run after an interrupted run, inserts no duplicates: the key is `vehicle_key`, `record_type`, `record_number` and `timestamp`, the key that the live writer uses (section 7.5). The importer looks a row up before it inserts it (section 18). A row that the live writer already stored under the key is kept and not replaced, as in the full run (the live writer replaces on the same key, section 7.5; the importer skips). The look-up and the insert are two steps, so a live row written between them would be replaced. The traffic counters are the one type for which the keys meet in practice, and they are skipped (next rule). Every other live row carries the time it was recorded; a clash would need the same vehicle, type, number and millisecond, and is accepted.
  - **Traffic counters of the current day** (owner, 2027-01-01). Both servers stamp `*-OVM-Utilisation` at midnight UTC and the live writer adds to the day's row every minute. The import skips the rows of the current UTC day and counts them as `skipped_utilisation` (section 18).
  - **Unknown vehicle.** A row for a vehicle id that is not in the core store is counted and skipped (`skipped_unknown_vehicle`).
  - **Older than the vehicle** (section 31, N2 B). A row whose timestamp is before the store vehicle's `created_at` is refused, counted as `skipped_before_vehicle` and listed with the reason `before_vehicle`. See section 18.
  - **Rules kept.** The column map, the lifetime clamp, the expired-row skip and the vehicle id checks of section 18 apply. `--dry-run` writes nothing.
  - **Usage errors (exit 2).** `[history] backend = "none"`, or `--history` given as well, writes nothing.
  - **Output.** The `history` line of section 18 (`imported`, `skipped_expired`, `skipped_existing`, `skipped_unknown_vehicle`, `skipped_before_vehicle`, `skipped_location`, `skipped_utilisation`) is printed at the end, with the skip list for history rows. Exit codes are those of `import-perl`.
- **`import-drupal-forum --live`.** It is allowed while the server runs. Without `--live` the command is for a stopped server and does not detect a running one (the operator's responsibility; the command has no check today).
  - **Refusal.** With `--live` it refuses (exit 1, nothing written) when the forum already has any thread or category that an earlier run of this import did not create, so posts written by live users can never be mixed into an import. A thread or category created by the import is the one that has `legacy_nid` or `legacy_tid`, and the `Forums` group of section 26.11. A forum with no thread and no category passes.
  - **Foreign content during the run** (section 31, L18). The check runs again before every batch, not only at the start. When foreign content has appeared, the import stops with exit 1 and no further batch is written. A conflict is counted as an error, not as `kept`.
  - **Reload.** At the end it sends `SIGHUP` to the server process named by `--pid-file <file>` (the file holds the process id as decimal text). Without `--pid-file` it prints the command to run (`kill -HUP <pid>`). A pid file that does not name a running process is reported as a warning and the command line is printed instead; it does not change the exit code. A pid below 2, or a value that is not a number, is never signalled: the command prints the `kill -HUP <pid>` line instead (section 31, L14). An unreadable `--pid-file` does the same. The report is written before the signal is sent.
  - **Server side.** On `SIGHUP` (and on `server.reload`) a forum build reloads its in-memory forum state: the category tree and every other forum cache, the feed caches and the sitemap caches (sections 12 and 26.14, RSS and sitemap). This is in addition to the config reload.
- **`[forum] notice`.** A string, empty by default, hot-reloadable. When it is not empty, every forum page shows it as a one-line banner. It is meant for the live forum import ("The forum is moving from the old site; it will be back shortly."). It is the optional top-level member `notice` (string) of the `forum.categories.list` answer, absent when empty. The server-rendered pages (below) carry it in the same answer, and the web UI draws the banner from it.

**New keys and tables of stage 6**

| Item | Where | Rule |
| :-- | :-- | :-- |
| `[limits] edit_window_hours` (24) | Section 12 | Edit and delete window; `0` = no limit; hot-reloads |
| `[limits] deleted_content_days` (30) | Section 12 | Days a soft-deleted post keeps its content; `0` = off; hot-reloads |
| `[limits] category_mails_per_day` (20) | Section 12 | Immediate category mails per user and UTC day; hot-reloads |
| `[forum] digest_hour_utc` (6) | Section 12 | UTC hour of the daily digest, 0 to 23; hot-reloads |
| `[forum] notice` (empty) | Section 12 | One-line banner on every forum page while not empty; hot-reloads |
| `[support] module_summary_timeout_s` (20) | Section 12 | Wait for the module summary of a new ticket (section 26.13) |
| `import-perl --history-only`, `--batch-pause-ms` (50) | Section 18 | Live history import |
| `import-drupal-forum --live`, `--pid-file` | Section 26.11 | Live forum import |
| `[history] notification_days` (30) | Section 12 | Lifetime of notification records; `0` = writing off; hot-reloads |
| Migration 0016 | Section 10 | `discuss_post_revisions`; `deleted_at` and `deleted_by` on `discuss_posts` and `discuss_threads` |
| Migration 0017 | Section 10 | `discuss_follows.seen_at`; `category_mail`, `digest_sent_at`, `category_mail_day`, `category_mail_count` on `discuss_user_settings`; `discuss_category_queue` |
| Migration 0020 | Section 10 | `discuss_posts.purged_at` |

## 27. openvehicles.com deployment: website and Apache front

Source: the planning spec SPEC-support-forum.md (section 26 names it). Today www.openvehicles.com is Drupal 7 on Apache 2.4 (Rocky Linux). After the cutover, ovms-server-x (the web UI is the whole website, section 15.1) behind Apache serves everything under www.openvehicles.com and api.openvehicles.com, and the custom HTTP ports 6868 and 6869 move from ovms-server-x to Apache, which keeps serving them for old clients. This section is stage 6 (section 19). Nothing here changes a deployment that does not use Apache.

### 27.1 Website

- **No separate site.** The website is the web UI of ovms-server-x, served at `ui_path = "/"` (sections 15 and 15.1). There is no Zola site, no `openvehicles-www` repository, no static document root for www.openvehicles.com, and no `/app/` path.
- **Feature `site`.** The website is the Cargo feature `site` (section 26.1). The cutover build is `--features site,forum,support`. A build without `site` has no landing pages (owner, 2026-12-21, S1, S2).
- **Content.** Five landing pages (`/` and `/home`, `/aboutus`, `/buy`, `/developers`, `/users`) were built with Glazed Builder in Drupal. They are rebuilt once by hand as React pages with the same text and images (section 15.1). Builder markup is not carried over. `/home` is shown as `/` (unknown paths show home in a `site` build, section 15.1). The news articles (`article` nodes) are obsolete (owner): they are not exported, and there is no `/news` and no `/rss.xml`.
- **Images** of the landing pages are files of the web UI build (embedded in the binary), not copies of the Drupal files directory.
- **Legacy files.** The Drupal files that imported forum posts use become forum attachments (section 26.11 "Drupal files"); there is no `/sites/default/files/` directory on the new site, and the redirect map sends old file URLs to the attachments. Ticket attachments and per-user files (user pictures) are not imported.
- **Navigation:** the frame of section 15.1.
- **Dropped:** the news articles and their feed, the Drupal site search (forum search replaces it), comments on articles, and Drupal accounts (ovms-server-x replaces them).

### 27.2 Hosts and paths

One server: Apache 2.4 with the event MPM, and ovms-server-x behind it on `127.0.0.1:6868` (plaintext, loopback only).

| Host | Path | Served by |
| :-- | :-- | :-- |
| www.openvehicles.com | everything, including `/`, the web UI's routes (`/forum`, `/support`, `/vehicles`, ...), `/files`, `/discuss/unsubscribe`, `/api/` (v1, v2 and `/api/v2/ws`) | ovms-server-x (`[http] ui_path = "/"`) |
| api.openvehicles.com | `/firmware/`, `/plugins/` | Static files (OTA and plugins; section 27.4) |
| | everything else | ovms-server-x (`/api/…`, `/api/v2/ws`, `/mqtt`) |
| api.openvehicles.com on ports 6868 (HTTP) and 6869 (HTTPS) | all | ovms-server-x, exactly as api.openvehicles.com on 443 (section 27.5) |
| openvehicles.com | all | 301 to `https://www.openvehicles.com` |

Apache forwards everything to ovms-server-x except `/firmware/` and `/plugins/` on api.openvehicles.com. Old `/sites/default/files/` URLs are redirected to the imported attachments (section 26.11).

- **TLS.** One certificate covers www.openvehicles.com, openvehicles.com and api.openvehicles.com, from Let's Encrypt with `certbot`, with an **RSA** key (`--key-type rsa --rsa-key-size 2048`, owner 2026-12-20: modules on 6870 and 8883 need RSA). A deploy hook copies it to the paths in ovms-server-x's `[tls]` and reloads both Apache and ovms-server-x (`SIGHUP`, section 12), because the MP and MQTT TLS listeners (6870, 8883) use the same certificate for api.openvehicles.com. Apache terminates TLS on 443 and 6869.
- **Port 80** redirects to HTTPS on every host, except `/firmware/` and `/plugins/` on api.openvehicles.com (section 27.4) and the ACME challenge path.
- **WebSockets.** `/api/v2/ws` and `/mqtt` are proxied with `ProxyPass … upgrade=websocket`. The proxy idle timeout is above 60 s, because the server pings every 20 s (section 8.4).
- **Sizing.** Apache's `MaxRequestWorkers` and `ServerLimit` must cover the HTTP and WebSocket connection caps of section 14 (1500 and 1000), because each proxied WebSocket holds a connection. This is checked with the stage 4 load generator through Apache before the cutover.
- **Body size.** `LimitRequestBody` on `/files` matches `attachment_max_bytes` of `[limits]` plus 64 KiB of multipart framing.
- **Headers to the server.** `ProxyPreserveHost On`, `X-Forwarded-For`, and `X-Forwarded-Proto https`.
- **Access log** (section 30, D8). Apache logs `%U` (the path) and not `%r` (the request line), so v1 passwords and tokens in query strings stay out of the log, which this server cannot control.
- **Version** (F2). `ServerTokens Prod` and `ServerSignature Off`, so Apache does not announce its version.
- **HSTS** (F2). The server sends `Strict-Transport-Security` without `includeSubDomains`. Add it only once every subdomain of openvehicles.com is served over HTTPS (an owner check before the cutover).
- **Memory** (D32). The systemd unit sets `MemoryMax=`; the value is in the packaging notes.

### 27.3 Changes in ovms-server-x for the proxy

- **`ui_path`.** `[http] ui_path` (default `/`) is specified in section 15. The deployment uses `/`.
- **`X-Forwarded-Proto`.** A request from a peer in `[server] trusted_proxies` with `X-Forwarded-Proto: https` counts as TLS for the `Secure` flag of the `ovms_session` cookie and for HSTS. From any other peer the header is ignored. This rule is SB-8 (section 25) and is already built. Stage 5 only verifies it behind a trusted proxy.
- **`public_url`.** `[http] public_url` is `https://www.openvehicles.com`. Passkeys therefore use the relying-party id www.openvehicles.com. Mail links, OIDC callbacks and the `Origin` check use that origin.
- **Legacy paths.** Apache serves the redirects (the web UI also handles `/home` and other unknown paths, section 15.1). The server has no Drupal-specific routes. Old Drupal `/support/…` paths are not redirected any more (owner, 2026-12-20: "no need to continue to support these"); they get the normal answer of the app. The rewrite rules on www.openvehicles.com:

  | Old path | New |
  | :-- | :-- |
  | `/user/register` (linked from the module firmware's server settings) | `/register` |
  | `/user/login`, `/user` | `/sign-in` |
  | `/user/password` | `/reset` |
  | other `/user/…` | `/vehicles` |
  | `/node/<nid>` of a forum thread, `/comment/<cid>`, `/forum/<tid>` | from the `RewriteMap` of the forum import (section 26.11) |
  | `/node` and `/rss.xml` | `/` |
  | `/ce`, `/cert`, `/certs`, `/certificate`, `/certification`, `/certifications`, `/fcc`, `/rohs` | `/certificates` |
  | `/news` | `/` |
  | `/newpartitions` | its forum thread |
  | `/forum/active` | `/forum/latest` |
  | `/search/node` | `/forum/search` |

- **Crawler files and feeds.** `/robots.txt`, `/sitemap.xml`, `/sitemap-{n}.xml` and the three forum feeds (`/forum/rss.xml`, `/forum/c/{slug}/rss.xml`, `/forum/t/{id}/rss.xml`) are served by ovms-server-x, so Apache forwards them like every other path and has no `robots.txt` or `sitemap.xml` file of its own (section 26.14). The old `/rss.xml` of Drupal is not the forum feed and still redirects to `/` (table above).

### 27.4 Things that must not change

- **Firmware OTA.** Modules fetch api.openvehicles.com `/firmware/ota/…` (the default in the firmware's `ovms_ota` component and in its web config), today over both HTTP and HTTPS. It stays a static directory on ports 80 and 443, with no redirect, because modules may not follow one.
- **Plugins.** `http://api.openvehicles.com/plugins` (the firmware's `ovms_plugins` component) stays the same way.
- **MP** on 6867 and 6870, and **MQTT** on 1883 and 8883, are served by ovms-server-x directly, unchanged.
- **docs.openvehicles.com** is hosted elsewhere and is not part of this work.

### 27.5 Ports 6868 and 6869 through Apache

OVMS-X connects to api.openvehicles.com on port 6869 today, and scripts may use either port. The old ports stay open indefinitely (owner, 2026-12-16), served by Apache. ovms-server-x keeps port 6868 but binds it on loopback only, and has no HTTP TLS listener.

- **ovms-server-x:** `[http] listen = "127.0.0.1:6868"`, `[http] tls_listen = ""`, `[server] trusted_proxies = ["127.0.0.1/32", "::1/128"]`. HTTP TLS, HSTS and the `Secure` flag of the cookie then follow `X-Forwarded-Proto` (section 27.3).
- **Apache** listens on 80 and 6868 (plain HTTP) and on 443 and 6869 (HTTPS, the same certificate), and forwards to `127.0.0.1:6868` from all four. Ports 80 and 443 follow section 27.2. Ports 6868 and 6869 forward everything with the same proxy rules as api.openvehicles.com on 443, WebSocket upgrades included.
- **Bind addresses.** Apache's `Listen` lines for 6868 name the public and the private addresses explicitly (for example `Listen 203.0.113.10:6868`, and the IPv6 address), never a wildcard (`Listen 6868` or `0.0.0.0:6868`). A wildcard bind covers loopback and clashes with ovms-server-x on `127.0.0.1:6868`. Ports 80, 443 and 6869 may use wildcards.
- **Port 6868** does not redirect to HTTPS, because old clients may not follow a redirect. It sends `X-Forwarded-Proto: http`, so no `Secure` session cookie is set on it, as today.
- **Documentation and new clients** use `https://api.openvehicles.com/…` on 443. OVMS-X may move to 443 in its own time, and nothing depends on it.
- **The cutover** changes ovms-server-x's listen addresses, which needs a restart (section 12). Apache takes over the public 6868 and 6869 in the same maintenance window.

## 28. Stage 5 decisions (2026-12-16 to 2026-12-19)

The owner decided these on the planning spec SPEC-support-forum.md (2026-12-16, its section 14), on the pre-start review (2026-12-17, its section 15) and on the following, review queue and split view (2026-12-17, its section 16). Each rule is stated in the section named.

**Owner decisions of 2026-12-16 (planning spec section 14)**

| # | Decision | Rule in |
| :-- | :-- | :-- |
| 1 | Old Drupal support tickets are left behind. They are not imported, and the old database export is kept for admin reference | 26.11 |
| 2 | Superseded: invalid Drupal names are not mapped. Decision 18 of section 25 accepts every name Drupal 7 accepts, so `import-perl` imports them as they are | 9.1, 18, 25 (decision 18) |
| 3 | Forum and support are off by default, and the release artefacts are built without them | 26.1, 18 |
| 4 | Forum posts of a deleted account are kept and shown as "deleted user" | 9.1 (Removing an account) |
| 5 | Ports 6868 and 6869 stay open indefinitely, served by Apache | 27.5 |
| 6 | Superseded 2026-12-19 (decision 26): the website is the web UI, not a Zola site | 15.1, 27.1 |
| 7 | No private staff notes on tickets in the first version | 26.2 |

**Owner decisions of 2026-12-17 (planning spec section 15)**

| # | Decision | Rule in |
| :-- | :-- | :-- |
| 1 | The username mapping is withdrawn: no `legacy_name`, no `username_mapped` report, no mapping in stage 5. The forum import resolves authors by canonical username | 9.1, 10, 19, 26.11 |
| 2 | GLM 5.3 Flash codes. After two failures in a round, that round alone falls back to `x-ai/grok-4.7`. The biggest server rounds run on `x-ai/grok-4.7` from the start | 19 |
| 3 | Admin actions are in the access log: an admin's `vehicle.password.reveal`, `vehicle.password.set`, `vehicle.password.regenerate` and `vehicle.update` on another user's vehicle write one row of kind "admin". Admin list operations are not logged | 8.4 (Access log) |
| 4 | A grantee's web UI connection appears in the owner's Apps tab like any app peer. Nothing is hidden | 8.4 (Vehicle access grants), 15 |
| 5 | Reopening a ticket restores no grant. Closing revokes them, and the opener grants again from the panel | 26.5 |
| 6 | The planning files (BRIEF.md, PROMPT.md, run-coder.sh, gate.sh) are prepared before the start. No code and no SPEC edits until the start | 19 |

Also recorded from the review: the CAPTCHA is our own code (9.1). A grantee's operations are an allow-list, so an operation added later is closed to grantees by default (8.4). `X-Forwarded-Proto` is already built (SB-8) and is only verified (9.2, 27.3). The forum and support pages use the Content Security Policy of section 14, and the Markdown renderer enforces the no-third-party-image rule (14, 26.4).

**Owner decisions of 2026-12-17 on following, the review queue and the split view (planning spec section 16)**

| # | Decision | Rule in |
| :-- | :-- | :-- |
| 1A | Following page, unread markers, header count, first-unread opening and category follow | 26.6 |
| 2A | Post-moderation with a shared review queue for moderators and admins | 26.7 |
| 3A | Two-pane split view at 1100 px and wider. Superseded in delivery 2026-12-19 (decision 26): client-side React panes, no server rendering | 26.10 |
| 4A | Stage split: stage 5 has the `reviewed_by` and `reviewed_at` columns, the `(thread_id, id)` index, the ticket read markers and the split layout of the support pages. Stage 6 has the following page, the forum unread markers, the category-follow mail, the review queue and the forum split layout | 19, 26.6, 26.10 |

**Owner decisions of 2026-12-18**

| # | Decision | Rule in |
| :-- | :-- | :-- |
| 22a | Changing a vehicle's owner keeps the car (first rule of decision 22, section 25): confirmed by the owner | 7.1, 7.6, 9.1, 25 |
| 22b | A new install stores history: the sample config keeps `[history] backend = "sqlite"` (second rule of decision 22, section 25): confirmed by the owner 2026-12-18 | 7.5, 12, 25 |
| 23 | `import-perl` trims leading and trailing whitespace of Perl vehicle ids and reports `vehicle_id_trimmed`; a clash is `vehicle_id_collision`; new ids keep the strict rule | 18 |
| 24 | SEC0-1 and SEC0-6 confirmed by the owner | 7.1, 8.2, 9.1, 11, 18 |
| 25 | News articles are obsolete: the website has only the five landing pages; `/node` and `/rss.xml` redirect to `/`; only files used by the pages and forum posts are copied | 26.11, 27.1, 27.3 |

**Owner decision of 2026-12-19 (site frame)**

| # | Decision | Rule in |
| :-- | :-- | :-- |
| 26 | The website of www.openvehicles.com is the React web UI at `/`, not a Zola site and not a server-rendered forum: a read-only website with read-only forums for a visitor who is not signed in; Sign in adds Support and My OVMS and write access to the forum. Menu signed out: Home (logo), About Us, Buy, Forums, Documentation (docs.openvehicles.com), Users, Developers, Service Status (status.openvehicles.com), Sign in; signed in adds Support, My OVMS, Sign out. Dark theme, shadcn/ui look, also for static content. The forum and support are React pages in this frame over v2 JSON operations; the server-rendered pages are replaced. The Zola site (`openvehicles-www`) and the `/app/` UI path are dropped. Apache forwards everything except `/firmware/` and `/plugins/` to ovms-server-x | 15.1, 8.4, 26.1, 26.3, 26.10, 27 |

**Owner decisions of 2026-12-19 (admin paging, API key limit, HEAD, version)**

| # | Decision | Rule in |
| :-- | :-- | :-- |
| 27 | Admin Users and Vehicles lists are paged on the server: `offset` besides `cursor`, `total`, `filter` or `status`, `sort` and `order`. The page size follows the screen height; the UI has a Pagination control. The admin user page has its own tabs | 8.4, 15 |
| 28 | `[limits] api_keys_per_user` (default 50, `0` = no limit, hot-reloads) counts keys and v1 tokens together; over it, `409` `limit_reached`. Perl had no limit and one script created 12,295 tokens. `import-perl` does not apply it. The cleanup before the import (newest 5 tokens per user, application and purpose) is done on a scratch copy of the Perl database (section 18) | 8.3, 8.4, 12, 14, 18 |
| 29 | Every `GET` route of the HTTP listeners also answers `HEAD` | 5 |
| 30 | New `--version` rule: the tag without `v`, plus `-<n>-g<hash>` after a tag | 18 |

**Security review sec0 (orchestrator decisions, 2026-12-18)**

Source: the code-only security review of stage 5 (`review-sec0.md`; 1 Blocker, 4 Major, 4 Minor, 3 Info) and the orchestrator's triage of it (`fix-sec0.md`). A decision marked pending changes visible behaviour and waits for the owner (none is pending now); the rest follow the existing model with the simplest safe option.

| Finding | Decision | Rule in |
| :-- | :-- | :-- |
| SEC0-1 (Blocker), **confirmed by the owner 2026-12-18** | Usernames `+`, `.` and `..` and vehicle ids `.` and `..` are refused everywhere (import: `invalid_username`, `invalid_vehicle_id`); MQTT refuses a subscription filter whose user level is a literal `+` or `#`, admins included (owner, 2026-12-19). A narrow parity delta: Drupal accepts these names | 7.1, 8.2, 9.1, 18 |
| SEC0-2 (Major) | A `mail` push registration over MP `p` or MQTT is stored unverified and sends the confirmation mail; push type compared without regard to case | 8.2, 11 |
| SEC0-3 (Minor) | At most `push_confirm_per_hour` (default 10, `0` = no limit) confirmation mails per user and hour; the resend gate keys on (vehicle, address); over the limit the target is stored unverified and REST answers `429` | 11, 12, 14 |
| SEC0-4 (Major) | `import-perl` checks the vehicle id first in every phase and skips a bad row with `invalid_vehicle_id` | 18 |
| SEC0-5 (Major) | `[history] queue_bytes` (default 64 MiB, `0` = no byte limit); shard channels hold `queue_records / 8` each | 7.5, 12 |
| SEC0-6 (Major), **confirmed by the owner 2026-12-18** | An owner change deletes the push registrations of users other than the new owner and revokes every active grant on the vehicle (`grant.revoked` rows). Refines decision 22, first rule | 9.1, 11, 25 |
| SEC0-7a (Minor) | Identifier lookup tries the username first, then the email | 9.1 |
| SEC0-8 (Minor), **accepted** | A password of 1 to 255 characters stays (owner decision 17). The web UI shows a hint under 8 characters later (lane B, minor) | 9.1 |
| SEC0-9 (Minor) | Text log subject in double quotes when it has a space or a double quote | 13 |
| SEC0-10 (Info), **accepted** | A change takes effect within 30 s through the existing re-check | 9.2 |
| SEC0-11 (Info) | The map tile origin must parse as a host-source, else the map is off with one startup WARN | 14, 15 |
| SEC0-12 (Info), **accepted** | Deploy docs already say to set `public_url` | 9.1 |

ALTCHA v2 challenge format (orchestrator, 2026-12-18): widget altcha 3.9.0; the v1 format and altcha 1.x are not used (advisory GHSA-mpmc-qchh-r9q8, old major). Rule in 9.1.

D1 follow-ups: `auth.captcha` answers `404` `not_found` when `[auth] captcha` is `off`, and `api.get` reports the captcha flag of its `auth` object (9.1, 12); `me.grants.list` with an API key answers `403` `forbidden` (8.4); `[auth.stopforumspam] timeout_seconds` replaces the planning spec's `timeout` (9.1, 12). Decision 22b is confirmed (see above).

## 29. Stage 6 decisions (2026-12-20)

The owner answered the twelve questions of the stage 6 planning on 2026-12-20: all as recommended, and item 10 with the owner's mailbox `mark@openvehicles.com`. The questions and answers are in `~/Documents/Hermes-OVMS/plan/stage-6/` (QUESTIONS.md, owner-decisions.md). The rules are in section 26.14, and in the places it changes.

| # | Decision | Rule | Sections |
| :-- | :-- | :-- | :-- |
| 1 | Author edit and delete window | 24 hours from `created_at`; `0` = no limit. After it: `403` `edit_window_closed`. Moderators any time | 12, 26.7, 26.14 |
| 2 | Revisions | `discuss_post_revisions` keeps the old body of every edit. "Edited …" is public. Earlier versions go to the author, moderators (support engineers for tickets) and admins | 26.2, 26.7, 26.14 |
| 3 | Soft delete | A delete sets `deleted_at`. The post vanishes when nothing visible follows it, and leaves a tombstone otherwise. The first post deletes the whole thread when no other author has a visible post, and leaves a tombstone otherwise | 26.7, 26.14 |
| 4 | Ticket posts | The same rules as forum posts. Support engineers and admins take the moderator's role. Event posts cannot be edited or deleted | 26.5, 26.7, 26.14 |
| 5 | Category-follow mail | Per user: `immediate` (default), `digest` or `off`. New threads only. At most 20 immediate mails per user and UTC day, the rest queued for the next digest. Notification-mail queue. One-click unsubscribe unfollows the category | 11, 12, 26.6, 26.14 |
| 6 | Following page | Threads card (unread first, then latest activity, 50 per page) and Categories card (new-thread count, Unfollow). Split view | 26.3, 26.6, 26.10, 26.14 |
| 7 | RSS, sitemap, robots | RSS 2.0 for the site, a category and a thread (newest 50); `/sitemap.xml` at the root (an index above 50,000 URLs); `/robots.txt`; 5-minute cache | 17, 26.3, 26.14, 27.3 |
| 8 | Server-side rendering | The Rust server writes the head, semantic HTML and an embedded JSON block into the index page of the public forum pages. The SPA starts from the JSON. Every visitor gets the same page | 15.1, 26.3, 26.10, 26.14 |
| 9 | Notification history | Notifications are `*-Log-Notification` history records with data `<A\|I\|E>,<text>`. `[history] notification_days` is 30. The tab reads them newest first, paged and searchable. With `backend = "none"` it shows the in-memory 50 | 4, 7.3, 7.5, 8.4, 12, 26.14 |
| 10 | Mail test | One mail checklist at the end-of-stage checkpoint on dev, with the owner's mailbox `mark@openvehicles.com`. It is rehearsed first with a throwaway address, and the owner's mailbox is never used in a rehearsal | 19 |
| 11 | Coder models | As stage 5: Grok (Hermes, Nous) for the large server rounds, GLM 5.3 Flash (cursor) for web and small rounds with Grok as the per-round fallback after two GLM failures, Sonnet for docs and reviews | 19 |
| 12 | Release plan | A fresh dump at cutover, push secrets outside the deploy tree, v1 limits equal to the Perl values, rehearsed on dev. Written after the features; no SPEC rule | 19, 27 |
| O1 | `edit_window_hours` is a `[limits]` key (orchestrator decision, pending owner confirmation) | It also governs ticket posts in a support-only build, and all discussion limits are in `[limits]` | 12, 26.9, 26.14 |
| O2 | DMC-dropped error notifications are not stored (orchestrator decision, pending owner confirmation) | Perl stored them, because its history write ran before the drop (`Push.pm:79-86`). Decision 9 as worded stores delivered notifications only | 7.3, 26.14 |
| O3 | Digest and cap state is in the database (orchestrator decision, pending owner confirmation) | `digest_sent_at`, `category_mail_day`, `category_mail_count` and `discuss_category_queue` survive a restart, so a digest is neither sent twice nor lost | 26.14 |

## 30. Stage 7 security decisions (owner, 2026-12-20)

The owner answered the security review sec6 (`~/Documents/Hermes-OVMS/review/sec6/`, reviewed at `10947b5`) on 2026-12-20. Every decision takes the recommended option, except **D7 = C** and **D15 = B with changes**. E1 to E12 and F1 to F12 take the recommended action of their row; E13 and F7 are accepted with no change, and F4 needs nothing. The fix brief is `~/Documents/Hermes-OVMS/plan/stage-7/BRIEF.md`. Each item names the finding, the rule and the sections that state it. The delta decisions of the stage 6 review are in section 31.

**Section A: confidentiality and authorization**

1. **D1 (ROLE-1).** One store accessor, `forum_post(id)`, returns forum posts only, and every forum handler uses it. A ticket post answers `404` to every forum operation, `forum.post.moderate` included. A guard test fails when a forum handler reads a post by another accessor. Sections 26.7, 8.4.
2. **D2 (USR-1).** The `command_audit` rows stay for 90 days. Owner-facing reads (`vehicle.commands.list`, `vehicle.command.get`, history reads) return only rows created at or after the current vehicle row's `created_at`. Admin audit keeps everything. No migration. Sections 7.5, 8.4, 10.
3. **D3 (CON-1).** A group message and the other relayed free text of MP (the text of `P`) refuse control characters (below 0x20, and 0x7F). The plaintext channel encoder refuses any payload with CR or LF. Section 8.1.
4. **D4 (USR-2).** Groups stay global (Perl parity). The user docs say that a group message is public to anyone who knows the group name. Section 8.1.
5. **D5 (EXT-2, USR-3).** The five operations `vehicle.summaries.list`, `vehicle.summary.get`, `vehicle.access.list` (`read`), `vehicle.summaries.upload` and `vehicle.summary.delete` (`vehicle`) are mapped. An operation with no mapping refuses every API key. A test covers every operation in `ops.rs`. Sections 8.4, 8.6.
6. **D6 (USR-4, USR-5).** An API key gets admin access to another user's vehicle only with the `admin` permission, enforced in the registry. A key never uses a grant (`grant_user` refuses a key). Section 8.4.
7. **D7 = C (EXT-1).** Accounts with TOTP keep account-password logins on MQTT, `MP-A 1` and per-request v1. v1 `POST /api/token` and the v1 cookie login refuse the bare password of a TOTP account with `401 Authentication failed`, the refusal of any v1 login. The TOTP setup screen and section 9.2 say that TOTP protects the web account and HTTP v2, not legacy app logins. Sections 8.1, 8.2, 8.3, 9.2, 15.
8. **D8 (EXT-10).** New `[mqtt] allow_password_on_plaintext`, default `true`. Section 27: Apache logs `%U`, not `%r`. Sections 8.2, 12, 27.

**Section B: support and moderator roles**

9. **D9 (ROLE-3).** A grant made from an access offer expires at the offer time plus the offered hours. A reassignment moves the grant for the remaining time only. A longer grant needs a new offer. Sections 26.5, 26.13.
10. **D10 (ROLE-4).** An access offer on a closed ticket is refused (`409` `conflict`). Section 26.5.
11. **D11 (ROLE-5).** When `support` goes from true to false, the user's grants with a `ticket_id` are revoked and the user's tickets are unassigned. Section 26.5.
12. **D12 (ROLE-2).** "Delete as spammer" answers `409` `ask_admin` unless the target owns no vehicles and either has forum content or registered itself within `[forum] spammer_max_age_days` (default 30). The StopForumSpam evidence does not name the moderator. Sections 9.1, 26.7, 26.13.
13. **D13 (ROLE-6).** The spam preview leaves out `tickets` unless the caller is a support engineer or an admin. Section 26.13.
14. **D14 (ROLE-8).** A post edit uses the checks of a post create (mute, verified email, rate). An edit by someone who is not a moderator clears `reviewed_at` and `reviewed_by`. Sections 26.7, 26.14.
15. **D15 = B, changed by the owner (INJ-2, ROLE-7).** The server serves avatars at `GET <ui_path>avatar/{user_id}`. It fetches Gravatar (`d=404`) and caches in RAM for `[forum] gravatar_cache_minutes` (60), a 404 included, bounded by `gravatar_cache_entries` (10000) and `gravatar_cache_bytes` (64 MiB), with a `gravatar_timeout_seconds` (5) timeout and `gravatar_fetches_concurrent` (4) fetches at once. `[forum] gravatar` stays, default `true`; `false` means no `author_avatar` and no fetches. `author_avatar` is the local URL, or absent. The answer carries `Cache-Control: public, max-age=<minutes × 60>`; unknown, deleted, disabled and never-forum-author users answer `404` with the same timing. The CSP drops gravatar.com. This applies to every place that emits `author_avatar` (JSON, server-rendered pages, feeds). Sections 14, 26.12, 15.

**Section C: authentication hardening**

16. **D16 (EXT-5).** A password change sets the session floor to now, revokes the access tokens of every refresh family, and gives the caller a fresh token. The floor is persisted (`users.session_floor`, both engines). Sections 9.2, 10.
17. **D17 (EXT-6).** After `[limits] totp_failures_per_day` (20) wrong codes, TOTP logins of the account lock for 1 hour and the owner gets a mail. New recovery codes have 80 bits and are stored as an HMAC under the data key; old codes verify until regenerated. Section 9.2.
18. **D18 (EXT-4).** Reset and resend-verification always answer `204`, never `429`. At most one mail per identifier per `[limits] reset_mail_minutes` (10). Sections 9.1, 14.
19. **D19 (EXT-9).** Accepted, no change.
20. **D20 (EXT-8).** New `[auth] captcha_cost`, default 1000, ten times the built-in 100. Section 9.1.
21. **D21 (USR-6).** Grant mail uses a fixed template with no owner-chosen text; at most `[limits] grant_mails_per_grantee_day` (5) per grantee. Section 8.4.
22. **D22 (USR-7).** Every `[limits] ws_access_recheck_seconds` (30) the access check runs again for each vehicle-scoped WS subscription. Removing an admin flag sends the session-end notice. Section 8.4.
23. **D23 (USR-9).** v1 refuses a vehicle that an admin has disabled, as v2, WS and MP do. Section 8.3.

**Section D: availability and scalability**

24. **D24 (SCL-01).** A set of dirty vehicles replaces the 128-slot projection queue and the global resync. Events mark a vehicle dirty; the projector publishes the latest value per metric of each dirty vehicle; an unchanged value is skipped and counted; presence and peers changes are part of the dirty set (the `client/<server>/active` watch depends on them). Gate: loadgen `soak-10k-full` and `storm-10k-fw` at the new head. Section 8.2.
25. **D25 (SCL-02).** A token bucket per MP session and per MQTT client: `[limits] messages_per_second` (50) and `bytes_per_second` (65536). A line larger than one second's byte budget is admitted when the bucket is full; the balance floors at 0 (owner, 2026-12-22), so the following lines wait only for the bucket to refill from empty, never for the excess to be paid back. The bucket meters what a client sends; server publishes never wait on it. A per-vehicle share of the history queue: `[history] queue_records_per_vehicle` (256). Sections 7.5, 8.1, 8.2.
26. **D26 (CON-2, EXT-11).** Device logins have their own per-address bucket, `[limits] device_login_per_minute` (60). The failure streak resets after `login_streak_reset_minutes` (15) without a failure. A successful v1 password check is not charged. **MP error line (orchestrator decision, confirmed by the owner 2026-12-20 (N12)):** when an `MP-C` login is refused because a login budget or back-off is in force (the throttle answers "unavailable"), the server sends one plaintext line `MP-S 1 busy` and closes. When the credentials are wrong (unknown vehicle, bad digest), it closes silently, as Perl does (`ApiV2.pm:460-470`). Reason: the module firmware counts a silent close while it authenticates as a wrong password and stops reconnecting for good after three; any other line makes it log "Invalid server message" and retry in 60 s (`ovms_server_v2.cpp:1129-1146`, `:246`, `:349-353`). Sections 8.1, 9.2.
27. **D27 (EXT-3, SCL-04).** Cheap credentials (vehicle password, API key, cache hit) are checked before any hashing wait. `hash_permits` defaults to cores − 1 (minimum 1). rmqtt `max_handshaking_limit` is set from `mqtt_connections`. v1 uses the device credential cache. Sections 8.2, 9.2.
28. **D28 (SCL-07, CON-3).** When a listener's pre-authentication pool is more than half full, the first-line deadline drops from 15 s to `[limits] mp_first_line_seconds_busy` (5), as `min(busy, normal)`. It applies to the MP first line, the MQTT CONNECT wait and the HTTP header wait; the WS hello (`ws_hello_seconds`) is not busy-aware. Refusals are logged once a minute with counts. Sections 8.1, 14.
29. **D29 (INJ-1).** Container nesting above `[forum] max_nesting` (20) renders as escaped plain text. Mail renders once per post. Previews are limited to `[limits] previews_per_minute` (30) per user. Section 26.4.
30. **D30 (SCL-03).** The history expiry deletes in batches (`expiry_batch_rows` 5000 per statement, `0` = one unbatched statement, `expiry_batch_pause_ms` 100) and runs hourly. `log_records_seconds` is unchanged. Section 7.5.
31. **D31 (SCL-05, INJ-3, SCL-06).** A body is read only up to `http_body_bytes` (64 KiB) before the session is checked. For uploads, rate, quota and `Content-Length` are checked before reading, `Bytes` is passed without copies, and `[limits] uploads_concurrent` (4) caps uploads. Downloads stream with `tokio::fs`. Sections 14, 26.8.
32. **D32 (SCL-13, SCL-14).** Default caps: MP 12000, MQTT 12000, WS 3000. A 10 s handler timeout (`handler_timeout_seconds`), a 5 s pool acquire timeout (`db_acquire_seconds`), a global WS outbound cap (`ws_outbound_total_bytes`, 512 MiB; the connection that would exceed it is closed at once with 4429). The timeout covers every route except `POST /files` and `GET /api/v2/ws`. `MemoryMax=` in the systemd unit. Sections 14, 27.

**Section E: low items**

33. **E1 (EXT-7).** Cookie sessions are cached in memory; `last_used_at` is written at most once a minute. `[limits] sessions_per_user` (50); the oldest session is dropped. Section 9.2.
34. **E2 (CON-4).** `[limits] connections_per_account` (32) per protocol. Section 14.
35. **E3 (CON-5).** MP `p` is limited per session by `push_registrations_per_minute` (10); the global lock is split per vehicle. Section 8.1.
36. **E4 (CON-6).** Session cleanup is a `Drop` guard. Section 8.1.
37. **E5 (CON-7, SCL-11).** MP seats are indexed by vehicle. Sharding waits for the D24 load test. Section 8.1.
38. **E6 (CON-8).** After a broadcast lag the resync sends the latest notifications and presence. Section 8.1.
39. **E7 (CON-9).** The MQTT client id is reserved in the authenticate hook. Section 8.2.
40. **E8 (SCL-08).** `forum.categories.list` uses one grouped query, cached 10 s. Section 26.14.
41. **E9 (SCL-09, SCL-10).** Throttle maps and log rate limiting evict expired entries first, then in O(1) (LRU). Section 14 ("No unbounded growth").
42. **E10 (SCL-12).** After a restart the persist writer writes about 100 vehicles per transaction. Section 7.6.
43. **E11 (INJ-4).** `//` and `/\` links are external; fragment links are handled in the single-page app. Section 26.4.
44. **E12 (INJ-5).** Attachments of an unreviewed post are `private` cache. The rule on non-image files moved (orchestrator, stage 7): the upload accepts a non-image file from anyone, and a forum thread, reply or edit that attaches one of the caller's own non-image uploads is refused `403` `forbidden` until the caller has a reviewed post (moderators exempt; checked before anything is stored). Tickets take any allowed file. Section 26.8.
45. **E13 (USR-8).** Accepted, no change (Perl parity, signed-in users only).

**Section F: info items**

46. **F1 (EXT-12).** The `Origin` check builds the scheme with `request_scheme`, which honours `X-Forwarded-Proto` from a trusted proxy. Section 8.4.
47. **F2 (EXT-13, INJ-6).** CSP gains `frame-ancestors 'none'; base-uri 'self'; form-action 'self'` (`base-uri 'none'` was the first wording; corrected in section 31, because the server writes a `<base href>` into the SPA index page). `includeSubDomains` for HSTS only once every subdomain is HTTPS (owner check). `ServerTokens Prod`. Sections 14, 27.
48. **F3 (EXT-14).** `push` is removed from v1 `permit=*` tokens of non-admins. Section 8.3.
49. **F4 (EXT-15).** Nothing to do.
50. **F5 (INJ-7).** Bidi controls (U+202A to U+202E, U+2066 to U+2069) are refused in titles and usernames. The username rule of section 9.1 already excludes them; the title rule is new. Section 26.4.
51. **F6 (INJ-8).** The dead `innerHTML` code of `discuss.js` is deleted. No SPEC rule.
52. **F7 (CON-10).** Accepted, no change (replies are matched on the command code only, as in Perl).
53. **F8 (ROLE-9).** The support operations take the session cookie only; a bearer JWT is refused. Sections 8.4, 26.5.
54. **F9 (ROLE-10).** Support sees module summaries only through the ticket copy or a grant. Section 8.6.
55. **F10 (ROLE-11).** The legacy HTML route `/discuss/u/{username}/spammer` is removed; only the JSON operation stays. Section 26.7.
56. **F11 (ROLE-12).** Attachments of hidden posts use `private` cache. Section 26.8.
57. **F12 (SCL-15).** Covered by the D24 load gate.

## 31. Stage 7 delta-review decisions (owner, 2026-12-20)

The owner answered the delta review of stage 6 (`~/Documents/Hermes-OVMS/review/sec7-delta/`, range `10947b5..bd35c98`) on 2026-12-20. Every decision takes the recommended option, except **N2 = B** and **N9 = B**. N12 confirms D26. The decisions are numbered N (Medium and above), L (Low) and I (Info), so they do not collide with D, E and F of section 30. The fix brief is `~/Documents/Hermes-OVMS/plan/stage-7/BRIEF.md`, step 3. Each item names the findings, the rule and the sections that state it.

**Section A: decisions N1 to N12**

1. **N1 (EDT-1, REG-1; extends ROLE-1).** D1's accessor `forum_post(id)` covers `restore` as well as `hide` and `unhide`, and the guard test that no forum handler reads a post by another accessor covers it. A ticket post answers `404` to every moderator action and stays deleted. Sections 26.7, 26.14.
2. **N2 = B (NOT-1, and the D2 floor).** The full `import-perl` run reads the oldest Perl history timestamp of each vehicle and sets the vehicle's `created_at` to the earlier of that and the car row's `changed`. `--history-only` accepts a row only when its timestamp is at or after the store vehicle's `created_at`; an older row is skipped, counted as `skipped_before_vehicle`, reason `before_vehicle`. D2 then filters owner reads by `created_at` unchanged. The full run gains one `GROUP BY` over the Perl history table, inside the cutover downtime. Sections 7.5, 18, 26.14.
3. **N3 (NOT-2).** `import-drupal-forum` links a Drupal author to a local account only when the username and the email match and the account's email is verified. Otherwise the post keeps the Drupal name, `author_id` is `NULL`, and the report says `author_unmapped`. Section 26.11.
4. **N4 = A (FOL-1, FOL-3, FOL-11, REG-13).** Category mail and the digest are a bulk mail class with their own queue, `[limits] bulk_mail_queue` (20000), and their own rate, `bulk_mails_per_minute` (60). They never evict alert, ticket or account mail. The fan-out runs in a background task, not in the poster's request. The daily cap is charged only for mail that is sent. A thread whose author has no reviewed post, or whose account is younger than `new_account_hours`, is mailed only after a moderator reviews it, and reaches the digest only after review. Sections 11, 12, 14, 26.6, 26.14.
5. **N5 (FOL-2).** The one-click unsubscribe `POST` of a mail client carries the token in the query string. The server reads the token from the query when the body has none. Sections 26.6, 26.14.
6. **N6 (EDT-2, EDT-10).** An edit is checked in full first (body, attachments, window, lock, rate) and then stored, with its revision and attachments, in one transaction. A refused edit stores nothing. The transaction also removes the duplicate-revision race on MariaDB. Section 26.14.
7. **N7 (EDT-4, EDT-6).** An attachment of a deleted ticket post, or of a deleted ticket, is visible only to support engineers and admins. Every ticket operation answers `404` to the opener of a deleted ticket. Sections 26.8, 26.14.
8. **N8 = A (SSR-1, REG-5, REG-4, SSR-6, REG-6).** The sitemap index is built once per cache period, and an out-of-range part is answered from it without a scan. One request fills an empty feed cache while concurrent requests for the same feed wait for it. D29's nesting cap sits inside the Markdown renderer, so feeds, server-rendered pages, revisions and mail are all covered. E8's cached category query also serves the server-rendered category and list pages. There is no extra server cache of anonymous pages. Sections 26.4, 26.14.
9. **N9 = B (SSR-2, REG-10).** Accepted: hiding, deleting, restoring or moving content does not clear the feed or sitemap cache, and `max-age` stays 300. A removed post can stay in a feed and in the sitemap for up to about 10 minutes (5 in the server cache, up to 5 more under `max-age`; longer behind a CDN). Section 26.14.
10. **N10 (REG-2, REG-3).** A post keeps at most `[forum] revisions_per_post` revisions (default 50; hot-reloads), the first one always, dropping the oldest after it. An edit is charged to the create rate (D14). The revisions operations (`forum.post.revisions.list`, `support.post.revisions.list`) page 20 per request with `limit` (at most 20), `cursor` and `next_cursor`. Sections 12, 14, 26.14.
11. **N11 (EDT-3, REG-12).** An edit uses the full create checks in the forum and in tickets: mute, verified email, enabled account, rate, new-account link and attachment rules, and the review reset for non-moderators. A delete needs only an enabled account, so a muted user can delete their own post. Sections 26.7, 26.14.
12. **N12 = A (D26).** Confirmed by the owner: a throttled `MP-C` login gets `MP-S 1 busy` and a close; wrong credentials close silently. Sections 8.1, 9.2, 30 (D26).

**Section B: L and I rows that change a rule**

13. **L1 (SSR-4).** A malformed `?page=` on a server-rendered page answers `400`. A page past the last answers `404` with `noindex` and no self canonical link. Section 26.14.
14. **L2 (SSR-5).** The feed cache is also bounded by bytes: `[forum] feed_cache_bytes` (default 33554432, 32 MiB; read at startup). Sections 12, 14, 26.14.
15. **L3 (SSR-8).** A site or category feed item uses the first visible post of the thread and that post's own author. Section 26.14.
16. **L4 (EDT-5).** Deleting the last visible post of a thread whose first post is already deleted deletes the thread. Section 26.14.
17. **L5 (EDT-7, FOL-4).** The digest and category-mail queries filter `deleted_at`. Section 26.14.
18. **L6 (EDT-8).** A ticket post delete closes the ticket only when the ticket is really deleted. The ticket `can.edit` hint uses the live `edit_window_hours`. A ticket edit uses the create validator. Section 26.14.
19. **L7 (FOL-5).** The header Following count (`forum.following.count`) leaves out deleted threads and posts, with the filters of the Following page. Sections 26.6, 26.14.
20. **L8 (FOL-6).** A title holds no control character, at create and at edit (`400` `validation`). The daily cap is charged only for sent mail (N4). Sections 26.4, 26.14.
21. **L9 (FOL-7, REG-15).** The HTML of a category mail escapes the author name and every link, as the digest does. Section 26.14.
22. **L10 (FOL-8).** The digest carries a signed unsubscribe link that sets `category_mail` to `off`, the `List-Unsubscribe` headers and a link to the settings. Sections 26.6, 26.14.
23. **L11 (FOL-9).** With no data key, the server sends no follow mail and no category mail, and logs one ERROR at start. No all-zero key. Section 26.6.
24. **L12 (FOL-10).** `forum.settings.get` has no `Origin` check; `forum.settings.update` keeps it. Section 26.14.
25. **L13 (NOT-3, REG-7).** D2's `created_at` floor also applies to the stored notification read (`vehicle.notifications.list`), the history list and summary, and both v1 `historical` queries. Sections 7.5, 8.4, 10.
26. **L14 (NOT-4).** A pid below 2, or one that is not a number, is never signalled: the command prints the `kill -HUP <pid>` line. The report is written before the signal. The recipe in the cutover docs no longer writes `0` for a stopped server. Section 26.14.
27. **L15 (NOT-5).** A reload builds and checks every part first and then applies all or none. Section 12.
28. **L18 (NOT-8).** The live forum import checks for foreign content before every batch and stops on it; a conflict is an error, not `kept`. Section 26.14.
29. **L19 (NOT-9).** The import escapes the Markdown link text and URL of a Drupal file name, and percent-encodes the paths of the redirect map (the Apache `txt:` map has no quoting). Section 26.11.
30. **L20 (NOT-10).** Accepted: a read grantee sees the whole notification history, as for history. Sections 7.5, 8.4.
31. **L21 (NOT-11).** The cutover and dev-host docs (`mysqldump --lock-tables`, backup checks, passwords not on command lines, no `curl -k`) and `tools/ovms-cleanup.sh` are handled in the stage 7 doc and code rounds. No SPEC rule.
32. **I1 (SSR-7).** The XML escape drops U+FFFE and U+FFFF. Section 26.14.
33. **I3 (EDT-10).** A delete of an already deleted post answers `204` only after the permission check. `forum.post.report` of a vanished post answers `404`. The edit-window arithmetic saturates and cannot overflow. Sections 26.7, 26.14.

**Section C: rows covered elsewhere or accepted**

34. **L16 (NOT-6, REG-9)** is covered by D30 (section 7.5). **L17 (NOT-7, REG-8)** is covered by D25's per-session bucket and per-vehicle queue share (sections 7.5, 8.1). **L22 (REG-3)** is covered by N10's per-post cap. **L23 (REG-6)** is covered by E8. **L24 (REG-14)** is covered by D29's single render per post at all three mail sites. **L25 (REG-16)** is covered by F1, which applies to the second `Origin` check as well (section 8.4).
35. **I2 (EDT-9), I4 (FOL-12) and I5 (FOL-13)** are accepted with no change. Soft-deleted bodies and revisions have no purge, and revisions keep a removed account's name; this goes into the account-deletion rules after stage 7 (I2). The Following page cost is revisited if the load gate shows it (I4). Unsubscribe tokens are signed, not encrypted, and live 365 days (I5).

**Section D: orchestrator correction to F2**

36. **F2, `base-uri` (orchestrator correction, d0b).** F2 (section 30, item 47) wrote `base-uri 'none'`. The server writes a `<base href>` into the web UI's index page (`with_base_href` in `crates/ovms-http/src/ui.rs`, section 15), and a browser ignores that element under `base-uri 'none'`, which breaks every relative URL of the SPA under a `ui_path` other than `/`. The CSP is now `frame-ancestors 'none'; base-uri 'self'; form-action 'self'`. Sections 14, 15, 30.

## 32. MCP endpoint (owner, 2026-12-24)

The server has one Model Context Protocol (MCP) endpoint, so that an AI client can read a vehicle and, if the owner allows it, send it a command. The three owner decisions are marked **Owner**. Everything else is marked **Orchestrator decision, pending owner confirmation**. `docs/user/mcp.md` is the guide for a vehicle owner.

**Owner decisions (2026-12-24)**

- **O1. Place.** **Owner.** The endpoint is in the server binary, on the existing HTTP ports. There is no separate process.
- **O2. Credential.** **Owner.** API keys only. There is no OAuth in this version. The non-goal of section 2 about a full OAuth 2.0 authorization server stands. A client that supports only OAuth cannot connect.
- **O3. Actions.** **Owner.** The tools are named actions. A raw console tool exists behind a config switch, `[mcp] raw_console`, which is off by default.

**Design (orchestrator decision, pending owner confirmation)**

- **M1. Route.** `POST /api/v2/mcp`, operation `mcp.post`. REST only (`x-websocket: false`, `x-access: write`). Any other method is `405` with `Allow: POST`. With `[mcp] enabled = false` the route answers `404`.
- **M2. Library.** `rmcp` 3.17, the official Rust SDK, with `default-features = false` and the features `server` and `transport-streamable-http-server`. The server has no hand-written MCP protocol code. Settings: no legacy session mode; answers are JSON (no event stream); the library's host allow-list is off, because the server is public and checks `Origin` itself (M4); the body cap is the server's own HTTP body cap. This serves the stateless MCP specification `2026-07-28` and the older clients that start with `initialize`. The server keeps no session.
- **M3. Credential.** `Authorization: Bearer` with a modern API key (`ovk_...`) that has `read`.
  - No credential, or a bad one: `401` problem+json with `WWW-Authenticate: Bearer`.
  - A session cookie is ignored.
  - A JWT access token is `403` `forbidden`.
  - A key without `read` is `403` with `error="insufficient_scope"`.
  - A deleted, revoked or expired key is a bad credential (`401`). A live key of a disabled account is `403` `account_disabled`.
  - A key is not limited to one vehicle. It reaches every vehicle of its owner, as the same key does on the ordinary API (section 8.4). An admin's key reaches another user's vehicle only with `admin`.
- **M4. Origin.** When `Origin` is present it must pass the rule that `GET /api/v2/ws` uses (section 8.4, `origin_matches`). Otherwise the answer is `403`. A missing `Origin` is allowed.
- **M5. One permission path.** Every tool calls the HTTP v2 dispatcher (`invoke` in `ovms-http`) with the key's own caller and an existing operation id. MCP adds no access check of its own and never calls the kernel or the stores directly. Command rate limits, redaction and the command log apply unchanged (sections 7.4 and 14).
- **M6. Tools.** Every vehicle tool takes `vehicle_id`.

  Read tools. The key needs `read`:

  | Tool | Arguments | Operation |
  | :-- | :-- | :-- |
  | `list_vehicles` | `limit`, `cursor` | `vehicles.list` |
  | `get_vehicle` | | `vehicle.get` |
  | `get_metrics` | `prefix`, `limit`, `cursor` | `vehicle.metrics.list` |
  | `list_notifications` | `limit`: 1 to 200, default 50; `cursor` | `vehicle.notifications.list` |
  | `get_history_summary` | | `vehicle.history.summary` |
  | `get_history` | `type`, `from`, `to`, `order`, `limit`, `cursor` | `vehicle.history.list` |
  | `get_command` | `command_id` | `vehicle.command.get` |

  Action tools. They are listed and callable only when the key also has `command`. Each one runs `vehicle.commands.create`:

  | Tool | Arguments | Code, params |
  | :-- | :-- | :-- |
  | `start_charge` | none | 11 |
  | `stop_charge` | none | 12 |
  | `set_charge_mode` | `mode`: `standard`, `storage`, `range` or `performance` | 10; 0, 1, 3, 4 |
  | `set_charge_current` | `amps`: integer 1 to 255 | 15 |
  | `start_cooldown` | none | 25 |
  | `set_climate` | `on`: boolean | 26; 1 or 0 |
  | `wake_vehicle` | none | 18 |
  | `lock_vehicle` | `pin`: 1 to 32 characters, no comma and no control character | 20 |

  The tools are rows of the table of named commands of section 33.8, which HTTP v2 shares. Unlock, valet (on and off) and homelink are named commands of HTTP v2 only and have no MCP tool. Unlock and homelink give physical access to the car or the garage. They stay reachable with `run_console_command` when the owner turns it on.
- **M7. Raw console and waiting.**
  - `run_console_command` (`command`: 1 to 512 characters, no control character) is sent as a text command. It is listed and callable only with `[mcp] raw_console = true` and a key with `command`.
  - The handler timeout is 10 s and a command may take 30 s (sections 7.4 and 14). An action submits the command and then waits. The wait ends at the earlier of two times: the submission plus `[mcp] command_wait_seconds` (default 5), and the request start plus `[limits] handler_timeout_seconds` minus 2. With a handler timeout of 0 only the first bound applies. A handler timeout of 1 or 2 means no wait. The raw console waits the same way as the named actions.
  - A command that is still open is returned with its state and id as a normal result. The text has the JSON, then a sentence that names `get_command`.
  - A wait that times out never submits the command again.
  - A command that ends in a final state other than success is a tool result with `isError: true` and the same body, for the actions and the raw console. `get_command` returns the same command as a normal result.
  - If the state of a submitted command cannot be read, the result carries the command and its id. It says that the command was sent and that the client must check `get_command` before it sends the command again.
- **M8. Results.** The REST body of the operation is returned as `structuredContent` and as the same JSON in text. A refused operation is a tool result with `isError: true` that carries the problem `code` and `detail`. It is not a protocol error. A tool that is unknown or not listed for the key, and bad arguments, are the protocol's invalid-params error. When the refusal is a validation failure, the list of errors is in the `data` of the JSON-RPC error. A `503` or a dropped connection may mean the command was already sent. The client must check the vehicle or its command log (`vehicle.commands.list`) before it sends again. The tools take no `client_ref` (section 33.4).
- **M9. Annotations.** The read tools set `readOnlyHint`. `run_console_command` sets `destructiveHint`.
- **M10. Discovery probes.** After a `401`, an MCP client probes `/.well-known/oauth-protected-resource`, `/.well-known/oauth-authorization-server` and `/.well-known/openid-configuration`, with or without a path suffix. The web UI fallback would answer `200` with HTML. These paths answer `404`.
- **M11. Config.** `[mcp]`: `enabled = true`, `raw_console = false`, `command_wait_seconds = 5`. All three hot-reload. The section is optional (section 12).

**What this does not change**

- The endpoint leaves the ordinary HTTP API unchanged. `[mcp] raw_console` limits the MCP endpoint only. The same key, with `command`, can still send any command, text included, through `vehicle.commands.create`. A key with `command` is therefore a key that can send any command, MCP or not. The named tools narrow what an AI client is offered, not what the key can do.
- A key is not limited to one vehicle (M3). The tools take a `vehicle_id`, and the registry decides, as it does for REST. A vehicle that the key's owner cannot reach is refused exactly as REST refuses it.
- `lock_vehicle` takes the vehicle PIN as an argument. The PIN passes through the AI client and its provider. The command log redacts it (section 7.4); the AI provider's log may not.
- A key is revoked as before, with `me.keys.delete`. It takes effect on the next request.

## 33. OVMS-X app support (owner, 2026-12-31)

This section is normative; each subsection names the sections of this document it updates.

### 33.1 Phone push registration over HTTP v2

An app that speaks only HTTP v2 registers its Expo push token with `vehicle.push.create`. No new operation is added.

**Request.** `PushCreate` has two forms, told apart by `type`:

- `{type: "mail", value}` is unchanged (section 11).
- `{type: "expo", value, app_id, name?, types?}`.
  - `value` is an Expo push token, in the form `ExponentPushToken[...]` or `ExpoPushToken[...]`. Anything else is `400` `validation`.
  - `app_id` is required, 1 to 128 characters, a stable id of the app install. It must not start with `mail:`, which is the prefix of email targets.
  - `name` is optional, at most 64 characters. It is a label such as "My phone".
  - `types` is optional: a list of one to three of `alert`, `error` and `info`, without duplicates. When it is absent, every type is delivered.
  - A member that is not listed is `400` `validation`.

**Who may register.**

- Only the **owner** of the vehicle, signed in with a token session (a JWT that carries a `sid`) or with an API key that has the `push` permission.
- A cookie session, and an admin who is not the owner, get `403` `forbidden`.
- A grantee or any other user gets `404` `not_found`, as for every vehicle operation outside the allow-list (section 8.4). A shared car sends no notifications to its grantee.
- Rules for `type: mail` do not change.

**Rules**

- **Repeat calls.** The key of a registration is (user, vehicle, `app_id`), as in section 11. The first call answers `201`. A repeat call replaces the token, the name and the types, sets `active` and renews `updated_at`, and answers `200` with the same `id`. A repeat call without `name` or `types` clears them. The app calls this at every start and when Expo changes the token.
- **Mail check.** The `feature_disabled` check for a missing `[mail]` or `http.public_url` applies to `type: mail` only. A registration of `type: expo` works without them.
- **Verification.** An Expo registration is active at once. It has no `verified` member and needs no mail.
- **Types.** The fan-out of a notification skips a registration whose `types` does not hold the type of the notification, before a delivery is queued. A registration with no `types` receives every type.
- **Where it is stored.** The row is stored under the owner, like every registration (section 25). It gets the new columns below, and `via` is `http-v2`.
- **One platform per server.** The app registers a car through one platform only on each server. Two registrations with different `app_id` values give every alert twice. When MP `p` or MQTT registers the same `app_id`, it overwrites the row and sets `sid`, `api_key_id`, `types`, `name` and `via` back to null.
- **Rate.** `[limits] push_registrations_per_minute_per_user` (default 60; `0` = no limit; hot-reloads) limits the Expo registrations that one user makes over HTTP v2 in a minute, all vehicles together, repeat calls included. Over the limit the answer is `429` `rate_limited` with `Retry-After`. MP `p` keeps its own per-session limit `push_registrations_per_minute`.

**Columns.** Core migration 0021 (both engines) adds these nullable columns to `push_registrations`:

| Column | Meaning |
|:--|:--|
| `sid` | The refresh family of the token session that made the row |
| `api_key_id` | The API key that made the row |
| `types` | Comma list of `alert`, `error`, `info`; null = all |
| `name` | Label, at most 64 characters |
| `via` | `http-v2` for a row made by this path, else null |

**Sign-out.** A registration is deleted with the session that made it.

- Deleted at once: `auth.logout` (the row of its `sid`), `me.sessions.delete`, `user.sessions.delete`, and the revocation of a refresh family by token-reuse detection.
- `me.sessions.deleteOthers` deletes every row of the user whose `sid` is not null and is not the current `sid`, whether the session still exists or not. This covers a session that has expired and no longer shows in `me.sessions.list`.
- A password change (`me.password.set`) or a password reset deletes every row of the user whose `sid` is not null. The app registers again with its new session.
- Deleting an API key (`me.keys.delete`) deletes the rows that carry its `api_key_id`. The daily sweep of expired API keys deletes their rows the same way, in the same transaction as the keys.
- **Not deleted:** a refresh token that expires after 30 days, the session sweep, and the eviction of the oldest session by the cap of section 9.2. A user who has not opened the app still expects alerts.
- Rows made by MP, MQTT or `import-perl` have no `sid` and no `api_key_id`. These rules never delete them.

**Listing.** `vehicle.push.list` shows `name` and `types` when they are set.

**Discovery.** `api.get` returns an object `app`. Its member `push` is `true` on a server that has this feature, so an app can tell an older server. The member is not required. Other items of this section add their own members to `app`.

**Web UI.** The Notifications tab shows the `name` of a registration when it has one (section 15).

**Unused registrations.** Section 33.13 reminds the user and then removes them. Every call that registers renews the row.

### 33.2 Expo delivery

The Expo message carries what the OVMS-X app needs: the notification id, the subtype, the priority and the Android channel. The server also reads the Expo receipts, so that a dead token is removed.

**One notification id.** The id is decided once, in the core, before the push job is queued, and it travels inside the notification.

- When the notification will be stored (a history backend, and `[history] notification_days` above 0), the id has the history form `<unix seconds>-<record number>` (section 7.3). The record number is taken before the push job is queued.
- Otherwise it has the counter form of the live list (the contract text of `Notification.id`).
- The live `add` row, the stored row of `vehicle.notifications.list` and the push show the same id.

**Expo message.** For an Expo registration the message keeps `to`, `title`, `body`, `sound` and the `data` members `vehicleid`, `alerttype` and `sent`, because older OVMS-X builds read them. The changes:

| Member | Rule |
|:--|:--|
| `data` member `id` | The notification id above |
| `data` member `subtype` | The subtype, only when it is not empty |
| `data` member `v` | The number 1 |
| `badge` | Omitted. A value of 0 clears the app's own count |
| `priority` | `high` for `alert` and `error`, `normal` for `info` |
| `interruptionLevel` | `time-sensitive` for `alert` only. The app must hold the matching entitlement |
| `channelId` | `alert`, `error` or `info`, only when the registration's `via` is `http-v2` (section 33.1). An MP or MQTT registration gets none, because Android hides a notification for a channel that the app has not created |

**Size.** The whole serialised message is at most 4096 bytes minus a reserve of 256 bytes, that is 3840 bytes. When it is longer, `body` is shortened at a character boundary and ends in the ellipsis `…`. The app reads the full text from the server. The same rule is not applied to the other channels by this item.

**Receipts.** A ticket that Expo accepts carries an id. The server keeps the ids and asks Expo for the receipts later.

- `[push_expo] receipt_check_minutes` (default 15; `0` = off; hot-reloads) is the age at which a ticket id is checked. The server reads receipts with `getReceipts`, in batches of at most 1000 ids.
- A receipt with `DeviceNotRegistered` deletes the registration, but only when its token is still the token that was sent. Any other receipt error is written to the registration's `last_error` as a short reason class, never a token or a response body.
- A receipt that Expo does not have yet is asked for once more at the next check, then dropped.
- The queue of ticket ids is in memory, bounded at 10,000 ids; the oldest id is dropped when it is full. A restart loses only a clean-up.
- Ticket errors keep the rules of section 11. A delivery through the push hub (section 8.5) has no registration, so it has no receipt check.
- There is no setting for an Expo access token. Enhanced push security stays off in the Expo project, because a self-hosted server could not send without the secret of Open Vehicles.

**Push hub.** The `queued` status of a hub result is final (section 8.5). The contract text of `PushDeliverResultRow` said that the hub holds the message for a later receipt check. That text was wrong and is corrected.

**Not yet proven.** Section 11 says that APNs and FCM have not been tried against Apple or Google. Expo uses its own credentials for both, so the OVMS-X app does not depend on them.

### 33.3 Sign-in for the app through the browser

A native app signs in through the browser, by any method the web UI offers (password and TOTP, passkey, OIDC, a new registration), and gets a token pair. This is a first-party hand-off with a one-time code and PKCE. It is not an OAuth server, so the non-goal of section 2 stands.

**Flow**

1. The app opens `<public_url><ui_path>app-sign-in?redirect=<uri>&state=<random>&code_challenge=<S256>` in the system browser. `redirect` must be exactly an entry of `[auth] app_redirects`. `state` is 1 to 512 characters. `code_challenge` is 43 characters of base64url: the S256 challenge of the app's `code_verifier`. No other method is supported.
2. A visitor who is not signed in sees the sign-in form at this address, on the clean page of section 15.1. Every method returns to the same path and query, OIDC included (section 9.2). A user who has no account registers as usual; "Back to sign in" on the registration and reset pages returns to the request of the app. Cancel under the form goes back to the app with `access_denied`.
3. A signed-in user sees the card "Sign in to OVMS-X as NAME?" with Continue, Cancel and "Use another account". The card is shown even when a web session exists, so another page cannot collect a code silently. "Use another account" signs the web session out and shows the sign-in page again.
4. Continue and Cancel call `auth.app.authorize`. The page then goes to `redirect_to` and also shows it as a link "Return to the app".
5. The app calls `auth.app.token` with `code` and `code_verifier` and receives a `TokenPair`.

**`auth.app.authorize`.** `POST /api/v2/auth/app/authorize`, REST only. It takes the cookie session only, with the normal `Origin` check of a cookie request (section 8.4). A bearer token is `403` `forbidden`, as for `support.*`. An API key is `403` `forbidden`. No credential is `401` `unauthenticated` with `approve: true`; `approve: false` needs none, because Cancel is also on the sign-in form. The body is `{redirect, state, code_challenge, approve}`. The answer is `200 {redirect_to}`.

- With `approve: true` the server makes a code, and `redirect_to` is `<redirect>?code=<code>&state=<state>`.
- With `approve: false` no code is made, and `redirect_to` is `<redirect>?error=access_denied&state=<state>`.
- Where `redirect` already has a query, `&` is used in place of `?`. `state` and `code` are percent-encoded.
- A `redirect` that is not exactly an entry of `[auth] app_redirects` is `400` `app_redirect_invalid`. The server never redirects to it.
- A bad `state` or `code_challenge` is `400` `validation` with a pointer. The page checks them the same way before it shows the card: a request that fails the check shows an error in the browser, and the app gets no redirect.
- With `[auth] app_redirects` empty the operation answers `404` `feature_disabled`.

**`auth.app.token`.** `POST /api/v2/auth/app/token`, REST only, no credential. The body is `{code, code_verifier}`. The answer is a `TokenPair`, made as for `auth.login` with `session: false`: the same scope, and a new refresh family that `me.sessions.list` shows as kind `token`. Its `auth_time` is the `auth_time` of the web session that approved the code.

- Every failure is the same `400` `app_code_invalid`: an unknown code, a used code, an expired code, a wrong `code_verifier`, a web session that has ended, a user who is now disabled. A wrong `code_verifier` also spends the code.
- A code works once. The check is the SHA-256 of `code_verifier`, in base64url without padding, compared in constant time with the stored challenge.
- Every call counts in the `login_per_minute` bucket of its source address (section 14). Over the limit the answer is `429` with `Retry-After`.
- With `[auth] app_redirects` empty the operation answers `404` `feature_disabled`.

**Codes.** A code is 32 random bytes in base64url. The server keeps only the SHA-256 of it, with the user, the challenge, the web session and its `auth_time`, in memory. A code lives `[auth] app_code_seconds` (default 60) in one process. The store holds at most 10,000 codes; when it is full, expired codes go first, then the oldest. One user holds at most 10 live codes; a new one drops that user's own oldest, never another user's. A restart loses all codes, and the app starts again. The server never logs a code or a verifier.

**`api.get`.** The member `sign_in_url` of the `app` object (schema `AppSupport`) is the absolute address of the page without a query, `<public_url><ui_path>app-sign-in`. It is `null` when `[auth] app_redirects` is empty or `http.public_url` is unset. A server without the feature leaves `sign_in_url` out, and a client treats it as `null`.

**Registration.** A new registration needs the verification mail. Its link opens a separate page that does not know about the app. That page adds the sentence "If you came from the app, return to it and sign in." No return path travels in the mail.

**Config.** `[auth] app_redirects` and `app_code_seconds` (section 12). Both hot-reload. `app_code_seconds` is at least 10 and at most 600; the config is refused outside that range.

### 33.4 Safe command retry

A phone that loses its connection after `vehicle.commands.create` cannot know whether the server took the command. A blind retry of homelink would open the garage and then close it. The member `client_ref` makes a retry safe. It works over REST and over WebSocket. MP, MQTT and MCP do not use it.

- **Member.** `CommandCreate` takes an optional `client_ref`: a UUID in its text form. It is allowed in every form of the body (`text`, `code`, and the named form of section 33.8). A value that is not a UUID answers `400` `validation` with pointer `/client_ref`. The server compares references in lower case.
- **Key.** A reference is held for the key (user, vehicle, `client_ref`). The user is the caller's user; the key of an API key is its owner. Two users, or two vehicles, never share a reference. The access checks of `vehicle.commands.create` run first, so a caller who may not command the vehicle gets the usual answer, never the stored command.
- **Time.** References are kept in memory for `[limits] command_ref_minutes` (default 10; `0` = off, and then the member is accepted and ignored; hot-reloads). The time runs from the first accepted command. A restart of the server loses every reference. After a restart the app reads `vehicle.commands.list` before it retries.
- **First request.** The command is accepted as today. The reference is reserved before the command is sent. Two requests with the same key at the same moment send one command. A request that is refused (`vehicle_offline`, `rate_limited`, `command_queue_full` or `forbidden`) releases the reservation, so the retry is a first request. A body that fails validation reserves nothing. A client that disconnects while the command is being sent does not free the reference.
- **Repeat with an equal body.** The server answers `202` with `Location` of the first command and the first command in its present state (it may be `completed`). It sends nothing to the module, does not count against the command rate limits (section 14), and writes no second audit row or access log row. The body is equal when the parsed members are equal, `client_ref` left out. An absent `params` equals an empty one. The answer is redacted like every command view (section 7.4).
- **Repeat with a different body.** The server answers `409` with code `command_ref_conflict` and sends nothing. The first command is not changed.
- **Cap.** `[limits] command_refs_per_user` (default 512; `0` = no cap; hot-reloads) is the live references one user holds at most, all vehicles together. When the user is at the cap after its expired references are gone, a NEW reference is refused with `429` `rate_limited` and `Retry-After`, the time until the user's oldest reference expires, and nothing is sent. A held reference is never dropped, and a repeat of a held reference still answers.
- **In memory.** An entry keeps the SHA-256 of the canonical body, not the body, so no PIN or other secret parameter stays in memory. The references are held per user: an insert cleans its user's expired entries, and the whole map is swept at most once a minute.
- **Answer.** The `client_ref` member is in the create answer (first request and repeat) and nowhere else. `Command` in `vehicle.command.get`, `vehicle.commands.list` and the command monitor does not carry it.
- **WebSocket.** `monitor: true` on a repeat subscribes to the existing command, with the rules of section 8.4. When the first command is already in a final state, the answer has no `monitor` member.
- **Discovery.** `api.get` reports `command_ref: true` in its `app` object. The member is optional; a client that does not find it treats the feature as absent.
- **MCP.** The MCP tools take no `client_ref`. Section 32 (M8) is unchanged: after a `503` or a dropped connection the client checks `vehicle.commands.list`.

### 33.5 Vehicle list: VIN, type and metrics

An app that lists many cars needs the VIN, the car type and a few metrics for each car. Before this change it opened one metrics subscription per car, and a connection allows 32 subscriptions (section 8.4).

- **`Vehicle.vin` and `Vehicle.vehicle_type`.** Every `Vehicle` row has two optional members, each a string or `null`. `vin` is the value of the metric `v.vin`. `vehicle_type` is the value of the metric `v.type`. The value comes from the live metrics, or from the persisted ones when the module is offline (section 7.6). A metric that is missing or empty gives `null`. For a public viewer of `DEMO` (section 16) the member `vin` is absent (left out, not `null`); `vehicle_type` is present. A grantee gets both. `vin` is for matching only. It does not prove ownership, and no access rule may depend on it.
- **`vehicles.list` parameter `metrics`.** A list of exact metric names in ONE comma-separated string, for example `v.b.soc,v.p.odometer`. With it, each row carries `metrics`, an array of `{name, value, updated, stale}` (the shape of `vehicle.metrics.list`, without `source`). The order is the order asked. A metric the vehicle does not have is left out, so the array may be empty. A name asked twice counts once, at its first place. Without the parameter, the rows, their order and the paging are as before and have no `metrics` member.
- **`vehicle.metrics.list` parameter `names`.** A list of exact metric names in ONE comma-separated string. It is an alternative to `prefix`: both together are `400` `validation`. The answer is the usual list, sorted by name, with only the metrics that exist. The same name rules apply.
- **Name rules.** A name has the form of `Metric.name`. An empty name (a leading, trailing or double comma, or an empty string), a name of another form, and a name that starts with `v2.` (the internal metrics, section 7.1) are `400` `validation`, with the pointer `/params/metrics` or `/params/names`. More names than the limit is `400` `validation` with the same pointer. The limits are `[limits] list_metrics_max` (default 16) and `[limits] metric_names_max` (default 64). Both hot-reload.
- **WebSocket.** Both parameters work in a call and in a subscription (`subscription.create`, member `params`). The snapshot is the same as the REST answer. A `vehicles.list` subscription with `metrics` also updates when a metric it names changes, at the `min_interval_ms` of the subscription. A row update uses the rules of section 8.4.
- **Access log.** When a grantee's `vehicles.list` carries `metrics`, the server writes the same `view` entry with detail `metrics` as `vehicle.metrics.list` does, for each granted vehicle in the answer. This happens on a REST call, at the start of a subscription and at its updates, and it is coalesced as every `view` entry is (section 8.4). The owner's own reads and an admin's own list are not logged, as before.
- **Update rate.** A subscription to `vehicles.list`, with or without `metrics`, does not attach an app peer (section 7.2) and must never do so, so it does not keep every car busy. Only `vehicle.metrics.list` and `vehicle.command.get` attach a peer. With no app peer attached, an MP module reports at its idle interval, 10 minutes by default in the firmware. The app opens `vehicle.metrics.list` for the car on screen. A `vehicle.metrics.list` subscription with `names` attaches a peer as it does without `names`.
- **Discovery.** `api.get` reports `list_metrics: true` in its `app` object. The member is optional.

### 33.6 Metric history, and no location history

The server keeps the current value of each metric. This item adds a short history of chosen slow metrics, and it removes the server's own copy of location records. The server does not log every metric change.

**Selected metrics**

- **Config.** Three keys under `[history]` (section 12). All three hot-reload.

  | Key | Default | Meaning |
  | :-- | :-- | :-- |
  | `sample_metrics` | `v.b.soc`, `v.b.soh`, `v.b.range.est`, `v.b.temp`, `v.b.12v.voltage`, `v.b.12v.voltage.ref`, `v.b.12v.current`, `v.p.odometer` | The metrics to record. At most 32 names. |
  | `sample_minutes` | 15 | The sampling interval in minutes. `0` = off. |
  | `sample_days` | 90 | How long a record is kept, in days. At least 1. |

- **Refused names.** The config is refused, with a message that names the metric, when `sample_metrics` holds an invalid name, a name that starts with `v2.`, or a position metric: `v.p.latitude`, `v.p.longitude`, `v.p.altitude`, `v.p.direction`, `v.p.location`, a name that starts with `v.p.gps`, or a name that starts with `v.p.valet.`. At start-up the server does not start, and a reload with such a list is refused and the running config stays (section 12). `sample_days` of `0` is refused the same way.
- **Record.** Every `sample_minutes`, the server writes at most one history record per vehicle. The type is `*-OVM-Metrics`, the record number is 0, the timestamp is the sampling time in whole seconds, and the lifetime is `sample_days` × 86400 seconds (clamped by `max_lifetime_days` like any record, section 7.5). `data` is a compact JSON object that maps a metric name to its value string, as `vehicle.metrics.list` shows it. The object holds only the listed metrics that exist, are not stale, and differ from the value last written for that vehicle and name. After a restart, every such metric is written once. When the object would be empty, nothing is written. A vehicle with no module uplink has only stale metrics and writes nothing.
- **Spread.** The sampling time of a vehicle inside the interval is set by a hash of its vehicle id, so that many vehicles never write at the same second.
- **Store.** The record goes through the bounded `H` queue (section 7.5) like every other history record: a full queue drops it and counts it in `records_dropped`. Expiry, the row limit, the deletion with the vehicle and the "reused vehicle id" rule of section 7.5 apply, and no migration is needed. With `history.backend = "none"` nothing is written. The type is an ordinary history type, so `vehicle.history.list` and `vehicle.history.summary` show it too.
- **Operation.** `vehicle.metrics.history`, `GET /api/v2/vehicles/{vehicle_id}/metrics/history`. It is not subscribable. MCP has no tool for it.
  - `names`: required, 1 to 8 exact metric names in ONE comma-separated string, on REST and over WebSocket alike. The name rules of section 33.5 apply (a name of the wrong form, an empty name or a `v2.` name is `400` `validation`, pointer `/params/names`), and so does a count above 8. A repeated name counts once. The name need not be in `sample_metrics`: a name that was never recorded gives an empty series.
  - `from` and `to`: RFC 3339, as in `vehicle.history.list` (`from` inclusive, `to` exclusive). `to` defaults to now. `from` defaults to 7 days before `to`. A `from` that is not before `to` is `400` `validation` with pointer `/params/from`.
  - `max_points`: an integer from 2 to 5000, default 500. It is the most points of one series. Another value is `400` `validation` with pointer `/params/max_points`.
  - **Answer.** `{"series": [{"name": "<name>", "points": [["<time>", <value>], …]}, …]}`. There is one series for each requested name, in the order asked, and the points are in ascending time order. `time` is the record's timestamp in RFC 3339 UTC. `value` is a JSON number when the stored value is a finite number, and the string otherwise. A name has a point only where its value changed, so the client draws steps. The first point in the range is not carried forward from before `from`.
  - **Thinning.** The server thins each series on its own, so that peaks survive. When a series has at most `max_points` points, all are returned. Otherwise the range from `from` to `to` is cut into `max_points` ÷ 2 (rounded down) buckets of equal length. Each bucket keeps its points with the smallest and the largest numeric value, or its first and last point when the values are not numbers. A bucket with one point keeps it.
  - **Access.** The same as `vehicle.metrics.list`: the vehicle's user, an admin, a grantee with `read` (the operation is on the allow-list of section 8.4), and any signed-in user for the public `DEMO` car (section 16). An API key needs `read`. Rows created before the `created_at` of the current vehicle row are not read (section 7.5). A read by a non-owner writes a `view` entry in the access log with detail `history`.
  - **History off.** With `history.backend = "none"` every requested name has an empty series.
- **Discovery.** `api.get` reports `metric_history: true` in its `app` object only when the sampler is on: `sample_minutes` above 0, a non-empty `sample_metrics` and a history backend. The flag follows a reload. The member is optional.
- **Size.** At the default interval a vehicle writes at most 96 records a day, 8,640 in 90 days. A parked car writes far fewer.

**No location history**

- **The 24-hour copy.** The message log (`history.log_records_seconds`, section 7.5) no longer writes the MP record `L` (location). A paranoid `E` envelope is not in the message log at all (section 7.5). Every other stored code is logged as before. This is a deliberate difference from Perl, which logged `L`. A script that reads old `L` rows gets none from new traffic. Android's 12 V battery screen reads `D` only, and is not affected. Rows of type `L` that are already stored are not deleted by this change; they expire as usual.
- **Import.** `import-perl` skips Perl history rows of type `L` and counts them as `skipped_location` (section 18). The skip list does not name them, because a live database has very many.
- **What stays.** The last known position stays in the persisted vehicle state (section 7.6), because the map needs it. Historical records that the vehicle sends itself are stored as before, positions included (`*-LOG-Trip`, `RT-GPS-Log`).
- **Trips and charges.** The app reads the module's own trip log and grid log records (`*-LOG-Trip`, `*-LOG-Grid`) through `vehicle.history.list`. The module writes them only when its trip log and grid log settings are on, and they are off by default. There is no route line.

### 33.7 Notification subtype

A stored notification keeps its subtype, so the app shows the same icon and filter after a restart.

- **Column.** History migration 1002 (both engines) adds a nullable text column `subtype` to `history_records`. Section 10 lists the migration.
- **Write.** Only a `*-Log-Notification` record sets it. The value is the subtype of the notification. It is null when the subtype is empty or is `-`. The `data` of the record keeps the form `<letter>,<text>` of section 7.3, so the v1 history API, the MP `H` output and every other reader see no change. The column is not part of the record key (section 7.5).
- **Read.** `vehicle.notifications.list` returns `subtype` on a stored row when the column is set, and leaves the member out when it is null. A row that is imported from Perl, and every notification that came from MP, has no subtype.
- **Live rows** are unchanged: they carry the subtype that the source gave.
- **No history backend.** The rows held in memory carry their subtype as before.
- **Other readers.** `vehicle.history.list`, `vehicle.history.summary` and the v1 `historical` routes do not show the column.

### 33.8 Named commands

The names of the MCP tools (section 32) are the model for a third form of `CommandCreate`. A client then needs no table of command codes, and the tables cannot drift apart (an older OVMS-X had cooldown as code 30; the firmware and the server use 25).

- **Form.** `{"name": "<name>", "args": {…}}`. `args` is an object and may be left out when the name takes no argument. The body has exactly one of `text`, `code` and `name`; anything else is `400` `validation` with pointer `/text`, as today. With `name`, a member `params` is refused (pointer `/params`). With `text` or `code`, a member `args` is refused (pointer `/args`). `client_ref` (section 33.4) is allowed in every form.
- **One table.** One table of names lives in `ovms-http`. The MCP tools and `vehicle.commands.create` both read it. MCP keeps its own tool list, its schemas and its answers (section 32). Four names are for HTTP v2 only and have no MCP tool.
- **Names.** The server turns a name into a code and parameters, and then sends a code command as section 7.4 describes.

  | Name | Arguments | Code | Parameters |
  | :-- | :-- | :-- | :-- |
  | `start_charge` | none | 11 | none |
  | `stop_charge` | none | 12 | none |
  | `set_charge_mode` | `mode`: `standard`, `storage`, `range` or `performance` | 10 | `0`, `1`, `3` or `4` |
  | `set_charge_current` | `amps`: integer 1 to 255 | 15 | the number |
  | `start_cooldown` | none | 25 | none |
  | `set_climate` | `on`: boolean | 26 | `1` or `0` |
  | `wake_vehicle` | none | 18 | none |
  | `lock_vehicle` | `pin` | 20 | the PIN |
  | `unlock_vehicle` | `pin` (HTTP v2 only) | 22 | the PIN |
  | `valet_on` | `pin` (HTTP v2 only) | 21 | the PIN |
  | `valet_off` | `pin` (HTTP v2 only) | 23 | the PIN |
  | `homelink` | `button`: integer 1 to 3 (HTTP v2 only) | 24 | the number minus 1: `0`, `1` or `2` |

- **PIN.** A `pin` is a string of 1 to 32 characters with no comma and no control character, the rule of the MCP tool `lock_vehicle`. It is the module's PIN for the lock, valet and unlock commands.
- **Homelink button.** The API numbers the buttons 1 to 3, as the console command `homelink <1..3>` does. The MP wire is 0-based: the module takes the number after `C24,` as the index and passes it unchanged to its homelink handler, and the console subtracts 1 before it calls the same handler. The server therefore sends `C24,0`, `C24,1` or `C24,2`. An MQTT module gets `homelink 1` to `homelink 3` through the table of section 7.4. A `button` outside 1 to 3 is `400` `validation` with pointer `/args/button`.
- **Validation.** An unknown `name` is `400` `validation` with pointer `/name`. A missing required argument, an argument of the wrong type, a value out of range, or an argument the name does not take is `400` `validation` with pointer `/args/<argument>` (for example `/args/pin`). The checks are those of the MCP tools. A name that needs no argument accepts an absent `args` or an empty object.
- **Same command.** The rest is as for a code command: the same permission (`command`), access and rate limits (section 14), the `409` `vehicle_offline` answer, and the command timeout. A grantee with `command` may send a named command (section 8.4). The command is stored and shown as a code command with its code and parameters, and has no `name` member. The redaction of section 7.4 applies to the code: for codes 20 to 23 the whole parameter, the PIN, is `***` in logs, the audit, the access log and every view of the command. A homelink button is not secret and stays.
- **Support of a car.** There is no reliable list of what a given car supports. The app learns it from the result codes `2` (unsupported) and `3` (unimplemented). An MQTT module returns no result code, so the app can only show the answer text (section 7.4).
- **Discovery.** `api.get` reports `named_commands: true` in its `app` object. The member is optional.

### 33.9 App settings store

A user keeps panels, paint colours and the platform order in one place on the server, so that a phone and a tablet share them. The server stores the content and never reads it. The app never puts passwords or tokens for other platforms in it. Vehicle names do not belong here (`vehicle.update`).

**Store.** Core migration 0023 adds `user_appdata` (section 10): `user_id`, `key`, `version`, `data`, `updated_at`; primary key (`user_id`, `key`); a row goes with its user (cascade, section 9.1). `data` holds the JSON value as compact text. `version` is an integer that is 1 when the document is created and grows by 1 at each `me.appdata.set`. `updated_at` is the time of the last write.

**Operations.** All three act on the caller's own documents. They are callable over WebSocket and are not subscribable.

- `me.appdata.get`: `GET /api/v2/me/appdata/{key}` answers `200 {key, version, updated_at, data}`. An unknown key is `404` `not_found`.
- `me.appdata.set`: `PUT /api/v2/me/appdata/{key}`, body `{version, data}`. `version` is the version that the caller replaces: `0` creates the document. `data` is any JSON value. The answer is `200 {key, version, updated_at}` with the new version and no `data`.
- `me.appdata.delete`: `DELETE /api/v2/me/appdata/{key}` answers `204`. An unknown key is `404` `not_found`.

**Key.** The key matches `^[a-z0-9][a-z0-9._-]{0,63}$`. Any other key is `400` `validation` with the pointer `/params/key`.

**Version check.** The check and the write are one transaction (compare and set). When the stored version is not the `version` of the request, the answer is `409` `appdata_conflict` and nothing changes. This includes `0` for a document that exists, and a version above `0` for a document that does not exist. The app then reads the document, merges and writes again. A delete loses the version history: a new document of the same key starts at version 1 again, so a client that deletes a document must not reuse a remembered version.

**Limits.** `[limits] appdata_bytes` (default 65536) is the size of the serialised `data`; a larger value is `413` `payload_too_large`, and nothing is stored. The body cap of the `PUT` route is `appdata_bytes` plus 1 KiB for the other members, in place of the generic 64 KiB cap of section 14, and the WebSocket dispatch of `me.appdata.set` takes the same cap in place of the generic WebSocket body cap of section 14. The config load refuses an `appdata_bytes` outside 1 to 1,000,000 (the WebSocket message cap is 1 MiB, and the range also bounds what an unauthenticated `PUT` can make the server buffer) and an `appdata_keys` below 1. `[limits] appdata_keys` (default 32) is the number of documents of one user. A `me.appdata.set` with `version: 0` that would pass it is `409` `limit_reached`; the count and the insert are in the same transaction. A write of an existing document is never refused for the count. Both values hot-reload.

**Access.** Sign-in sessions only: the `ovms_session` cookie or a JWT. An API key is `403` `forbidden`, whatever its permissions (section 8.4). A cookie `PUT` or `DELETE` has the normal `Origin` check.

**Privacy.** The server never logs `data`, and the audit has no entry for these operations.

**`api.get`.** The member `appdata` of the `app` object (schema `AppSupport`) is `true` on a server that has the three operations. A server without them leaves it out, and a client treats it as `false`.

### 33.10 Metric names file

No API operation and no database change is added. The file is documentation that clients copy at build time.

- **File.** `docs/api/metrics.json` is one JSON object: `{"metrics": [{"name", "type", "unit", "label"}]}`. It lists all 207 standard metrics (the `MS_*` names of the firmware), sorted by `name`. A name appears once.
- **Members.** `name` is the metric name. `type` is one of `bool`, `int`, `float`, `string`, `vector`, `set`; it is taken from the firmware metric header. `unit` is the unit text (for example `%`, `km`, `°C`), or `null` when the metric has none. `label` is the human label of section 7.1 and is never empty. No other member is present.
- **Generator.** `tools/metric-labels.py` writes the file. It reads the name and the label from the firmware user guide, and the type and the native unit from the firmware metric header and source. The unit is the one that the value on the wire has. The file is committed. A reader never gets it from the server at run time.
- **Web UI.** The UI imports `docs/api/metrics.json` at build time. The files `web/src/metrics/labels.json` and `web/src/metrics/units.json` are removed. A unit that the UI showed wrongly before now follows the firmware (for example `v.c.time` in seconds).
- **Fix of section 7.1.** All 207 names have a label. The earlier sentence that 17 names lack one was wrong, and it is removed.
- **Check.** A test reads the file and checks the shape, the order, the count of 207, the allowed types and that every label is non-empty.

### 33.11 Vehicle artwork

Hosting work outside this repository. The server has no artwork routes. Section 33.14 stores the owner's choices.

### 33.12 Admin broadcast

An administrator sends one push notification to every registered phone. Two operations do it, and the web UI has a page for it. The message is also stored in the notification list of the cars it goes to. There is no live fan-out and no mail.

**Operations** (`/api/v2/admin/push/broadcast`; administrators only; API key permission `admin`; REST and WebSocket)

- `admin.push.broadcast.create` is `POST`. The body is `{type, text}`. `type` is `info` or `alert`. `text` is 1 to 1,000 characters, not only white space, and may have several lines. It answers `202` with the same body as `admin.push.broadcast.get`, taken at the start. The broadcast then runs in the background.
  - `400` `validation` for a bad body.
  - `409` `broadcast_running` when a broadcast is still running.
  - `409` `broadcast_empty` when no phone would be reached.
- `admin.push.broadcast.get` is `GET`. It answers `{phones, last}`:
  - `phones` is `{total, apns, fcm, expo, not_configured}`, the phones that a broadcast would reach now. `gcm` registrations count as `fcm`. `not_configured` is the number of phones on a channel that has no credentials; they are skipped and are not in the other counts. `total` is `apns` + `fcm` + `expo`.
  - `last` is `null` before the first broadcast of this process, and otherwise `{type, total, sent, failed, started_at, finished_at, by}`. `by` is the username of the administrator. `finished_at` is `null` while the broadcast runs.
- Neither operation is subscribable. A key needs the `admin` permission.

**Who is reached.**

- Every active registration of type `apns`, `fcm`, `gcm` or `expo`, on an enabled vehicle with an enabled owner. Mail targets are not reached.
- A phone is one (channel, token) pair. Registrations with the same channel and token count and receive once, even when they are on several vehicles.
- The message names one car of that phone, the one whose registration was renewed last (`updated_at`), because the present apps expect a vehicle id.

**Delivery.**

- The message is stored as a notification (section 26.14) of every car that has a registration of a reached phone, so the web page and the apps list it with the car (owner, 2026-12-31). It is stored when the broadcast starts, whatever the result for each phone, and as every notification it needs a history backend and `notification_days` above 0. A phone still gets one push, however many cars it has.
- The message is not sent to connected apps, MQTT or modules. A subscription to `vehicle.notifications.list` shows the new record, as for any stored notification.
- `sent` counts the phones whose message the channel accepted. `failed` counts every other phone, a dead token included. Both rise while the broadcast runs. It ends when every phone has a result. A dead token is removed as for any other push (sections 11 and 33.2).
- The text is shortened on every channel as in section 33.2: at a character boundary, ending in `…`, so that the serialised message stays at most 4096 bytes minus a 256-byte reserve.
- The Expo message of a broadcast has no notification id, because one push can stand for the notifications of several cars.

**Pacing.**

- `[limits] broadcast_pushes_per_minute` (default 600; `0` = no pacing; hot-reloads) is the rate of the one shared paced sender. Section 33.13 uses the same sender.
- The sender has at most half of the push workers busy, so a push service that does not answer cannot hold up vehicle alerts. It never displaces a vehicle alert and does not use the per-vehicle notification budget.
- Progress is held in memory. A restart ends a running broadcast and it is not resumed, so that nobody gets it twice.

**Audit.** One INFO line is written when a broadcast starts: the administrator, the type, the number of phones and the text.

**Web UI.** The Admin pages gain a section **Broadcast**, after Users, Vehicles and Server (section 15). It has the type, the message with a character count, the number of phones that it will reach, and Send. A confirmation repeats the message and the number. The page then shows the progress.

### 33.13 Unused phone registrations

A phone registration that the app no longer renews is first reminded, and then removed. This keeps tokens of dropped phones and of cars that the user no longer looks at out of the store.

**What "unused" means.** The age of the registration is the time since `updated_at`. Every call that registers renews it: `vehicle.push.create` over HTTP v2, MP `p` and MQTT `client/<cid>/push` (sections 11 and 33.1). The Android and iOS apps register again when the user opens a car, for that car only. OVMS-X over MP registers on connecting. `last_used_at` is not used: it is the time of the last push, not of the last use.

**Config.** Two keys under `[limits]`; both hot-reload:

| Key | Default | Meaning |
|:--|:--|:--|
| `push_reminder_days` | 90 | Age at which the reminder is sent. `0` = no reminder |
| `push_remove_days` | 100 | Age at which the registration may be removed. `0` = never remove |

When both are not `0`, `push_remove_days` must be greater than `push_reminder_days`. Both are at most 36500. Otherwise the config is refused at load and at reload. In this section "the gap" is `push_remove_days` minus `push_reminder_days`, in days (10 by default). A day is 86,400 seconds.

**Column.** Core migration 0022 (both engines) adds the nullable column `reminded_at` (UTC ms) to `push_registrations`. It is the time at which the push service accepted the reminder. Every upsert of a registration sets it to null, so renewing clears the reminder.

**The job.** It runs with the hourly retention sweep, in two steps.

1. **Remove.** Delete a registration when all of these are true:
   - the age is at least `push_remove_days`, and `push_remove_days` is not `0`;
   - its channel is configured (below);
   - when `push_reminder_days` is not `0`: `reminded_at` is set and is at least the gap old. A row that was never reminded is not removed, even when it is older than `push_remove_days`. This is the case after the import from Perl, which keeps the old dates, and after a long stop of the server: the row gets its reminder first.
   - when `push_reminder_days` is `0`: the age alone decides.
   - A row with `active = 0` has no usable token and gets no reminder. Only its age decides: it is removed at `push_remove_days`.
2. **Remind.** Take every registration whose age is at least `push_reminder_days` (when it is not `0`), whose `reminded_at` is null, which is `active` and whose channel is configured. Group them per phone, that is per (channel, token). Send one reminder to each phone, naming the cars that are concerned. Set `reminded_at` of those rows when the push service has accepted the reminder, and only where `updated_at` is unchanged, so a renewal wins. A reminder that failed, or that was still waiting when the server stopped, does not count: it is sent again in a later run, and the registration is not removed. While the reminders of one run are still being sent, the next run sends none.

The removal step runs first, so a row that is reminded in a run is never removed in the same run.

**Which registrations.** Types `apns`, `fcm`, `gcm` and `expo`, from HTTP v2, MP and MQTT alike. Mail targets are left alone, because no app renews them. The registrations of a disabled car or a disabled owner get no reminder. A registration on a channel that is not configured (no credentials) gets no reminder and is not removed.

**The reminder.**

- It is an `info` push to the phone. Like a broadcast it names one of the phone's cars as the vehicle id, the one renewed last (section 33.12).
- Suggested text: "You have not viewed MYCAR in the OVMS app for 90 days. Open the app and view this car to keep its notifications. They stop on 10 April." For several cars the text says "these cars", lists the first three names and then "and N more". The car is named by its name, or by its id when it has none. The days are those since the latest renewal among the named cars. The date is the day on which the earliest of those registrations can be removed: the later of (`updated_at` + `push_remove_days`) and (now + the gap). With `push_remove_days` at `0` the second sentence of the text is left out.
- It is sent by the paced sender of section 33.12, at `[limits] broadcast_pushes_per_minute`. It is not stored in any vehicle's history and is not sent to connected apps or modules.

**Log.** A run that reminded or removed something writes one INFO line, component `push`, with the number of phones reminded and the number of registrations removed.

### 33.14 Vehicle appearance

Owner, 2027-01-01. The owner's choice of picture, paint and wheels is a property of the vehicle on the server, so that the web UI and the app show the same car. The pictures are those of the public catalogue (the OVMS-X-catalogue repository, section 33.11).

- **`Vehicle.appearance`.** Every `Vehicle` row has the object `{model, paint, wheels}`, each a string or `null`. `null` means not chosen. Everyone who can read the vehicle sees it, a grantee and a public viewer of `DEMO` included.
  - `model` is a catalogue id, `^[a-z0-9][a-z0-9-]{0,63}$`. Without one, or with one that the catalogue no longer has, a client takes the car that matches `vehicle_type` by the catalogue's rule.
  - `paint` is `^#[0-9a-f]{6}$`. Without one a client uses its default colour.
  - `wheels` is a wheel finish of the catalogue, with the form of `model`. Without one, or with one that the car does not have, the wheels are as pictured.
- **The server checks only the form.** It does not read the catalogue, so a new car needs no server change and an unreachable catalogue blocks nothing.
- **Setting it.** `vehicle.update` takes `appearance`, a merge patch of its own: a member that is left out stays, `null` clears it, and `null` in place of the object clears all three. The rights are those of `name`: the owner or an admin. A bad value is `400` `validation` with the pointer, for example `/appearance/paint`, and changes nothing. There is no separate operation.
- **Live.** A `vehicle.update` wakes the owner's open `vehicles.list` and `vehicle.get` subscriptions at once.
- **Columns.** Core migration 0024 adds `appearance_model`, `appearance_paint` and `appearance_wheels` to `vehicles`. An owner change keeps them.
- **Config.** `[http] catalogue_url` (default `https://catalogue.openvehicles.com/catalogue.json`; empty turns the pictures off; hot-reloads) is the address of the list. `api.get` reports it as `catalogue_url`, or `null`. It must parse as a host-source, like `map_tile_url`; otherwise the pictures are off, with one startup WARN. Its origin is added to the CSP (section 14).
- **Web UI.** The browser loads the list once per page load, without credentials. The vehicle list, the Status tab and the Appearance card of the Settings tab show the car. The card edits the three members and sends only those that changed. Without a catalogue there is no picture and no card, and nothing else changes.
- **Not stored.** A photo that the owner chose in the app stays on that phone.

## Open questions for the owner

SEC0-1 (reserved names `+`, `.`, `..`) and SEC0-6 (an owner change deletes other users' push registrations) were confirmed by the owner on 2026-12-18 (section 28). The history setting of the sample config (section 25 decision 22, second rule) was confirmed by the owner on 2026-12-18: a new install stores history (the sample keeps `[history] backend = "sqlite"`; the built-in default when the key is absent stays `none`).

The retention of utilisation rows (section 25 decision 18) is no longer open: the owner decided on 2026-12-17 to keep each day's row for 90 days. The owner's answers of 2026-12-17 on AP-C, Drupal, plain passwords, `/mqapi` and `/file`, and the telephone field are decided rules in that decision.
