# OVMS Server X 5.0 release candidate 1

Version: `5.0.<to be filled at tag time>` (scheme `5.0.<YYYYMMDD>-<sha>`). Tag: `v5.0.<to be filled at tag time>-rc1`.

## 1. What this is

OVMS Server X is a rewrite of the Perl OVMS server (v3) in Rust. It is one binary with a web UI. It serves the same modules and apps as the Perl server, and adds a new API and a new web UI.

Try this release candidate if you run the Perl server for a few cars and want to move, or if you want a trial install next to it. It is not yet checked with real modules and apps (see section 6). Do not move a car you depend on without a backup of the Perl database.

## 2. What is new compared with the Perl server

### Protocols kept

| Protocol | State |
| :-- | :-- |
| MP v2 for modules and apps (`MP-A 0`, `MP-A 1`, `/apiv2`, `MP-B`, `MP-C`) | Kept. Perl demo clients run against it unchanged. |
| HTTP v1 API (60 operations, both URL spellings) | Kept. Checked against a live Perl server (see section 3). |
| MQTT v3 with the firmware's topics, over TCP, TLS and WebSocket (`/mqtt`) | Kept. |

### New

- **HTTP v2 API and WebSocket.** REST at `/api/v2/` and a JSON-RPC WebSocket at `/api/v2/ws`. The MQTT topics and the APIs are described in OpenAPI and AsyncAPI files in `docs/api/` of the source repository. The tarball does not ship them.
- **Web UI.** Sign in, vehicle list, and per vehicle: Status (live metrics, charging, location map), Metrics, Shell (send commands), History, Apps, Notifications, Settings. A Connect panel shows the host, ports, vehicle id and module password for MP and MQTT. Admin pages cover users and vehicles. My Account has security, sessions, API keys and delete account.
- **Browser connections are labelled.** The Apps tab tells a real app from a browser ("Apps 1 · Browsers 2").
- **Location map.** A small map on the Status tab. Default tiles are from OpenStreetMap. The attribution is collapsed to an (i) control. Set `[http] map_tile_url` to use your own tile server, or to `""` to turn the map off.
- **TOTP** with recovery codes. Passkeys (WebAuthn). OIDC sign-in, where you configure a provider.
- **API keys with permissions.** Permissions are independent. Only an admin can make a key with `admin` or `push`.
- **Sessions.** List your sign-in sessions, sign out one, or sign out all the others. Password change, reset and sign-out-everywhere also end v1 tokens. Sensitive changes ask you to sign in again if the last sign-in is older than 10 minutes.
- **Email notification targets need confirmation.** A new email target gets one link by mail. Nothing is sent until you click it.
- **History store choice.** SQLite, or MariaDB over TLS. The core data store has the same choice.
- **Push notifications.** Code for APNs, FCM, Expo and mail is in. Real APNs and FCM are not checked yet (section 6).
- **Vehicle passwords you can set.** The owner or an admin can show, set or regenerate a module password. An owner can change a vehicle's owner (admin).
- **`import-perl`.** One command that copies users, vehicles, API tokens, push registrations and car state from the Perl database (section 4).
- **Hardening.** Per-source and per-account login limits, connection caps, `fail2ban` filter and jail, a hardened systemd unit. Four review rounds plus three security reviews closed with no open Blocker or Major.

## 3. Compatibility deltas versus Perl

The behaviour of HTTP v1 was compared byte for byte with a live Perl server (111 requests, replayed offline in CI). The first ten rows are the differences that comparison asserts. They are the ten ids in `DELTAS` (`checks/golden/golden_v1.py`, listed in `checks/golden/README.md`). Two of them are not behaviour changes: row 4 (a fresh token cannot match) and row 9 (the golden run seeds Perl by SQL). The stage 3 harness had twelve ids. Stage 4 removed two (`status-no-record` and `history-counts`) when the server was made to match Perl. Earlier reports that say nine are out of date.

| Behaviour | Perl | Server X | Why |
| :-- | :-- | :-- | :-- |
| 1. `carawake` in `/api/status` and `/charge` | Reads the cooling bit, so 0 | Reads doors3 bit 0, so 1 when awake | Perl bug (`ApiHttpCore.pm:467`). |
| 2. `alarmsounding` | Reads an unused bit, so 0 | Reads doors4 bit 1, so 2 when sounding | Perl bug (`:474`, `:744`). |
| 3. `GET /api/token` list | Shows the stored token in full | Shows each token masked | Tokens are stored as SHA-256 only. |
| 4. `POST /api/token` | Returns the token | Returns a fresh token; the golden test masks it before the compare | Not comparable between two processes. Listed so the test is honest. |
| 5. `/api` with no function | Reason phrase `Unrecongised API call` (misspelt) | `not found` | Perl typo (`:1054`). The contract says `Unrecognised API call` for an unknown function and `not found` for a path that is not an API route. |
| 6. A path that is not an API route | 404 `not found` | The web UI page | The UI uses client-side routes. |
| 7. `GET /api/tpms` with a `Y` record | The handler dies (`max` is not imported); 404 | 200, numeric maximum | Perl bug (`:551`). |
| 8. `GET /api/lock` | 404 (case typo in the handler name, `:784`) | 501 | Perl bug. The contract says 501. |
| 9. "Module connected" in `/api/vehicle` and `/vehicles` | Perl's golden run seeds by SQL | Reports the real uplink | Test setup, not a behaviour change. |
| 10. Derived fields in `/api/status`, `/charge`, `/protocol` | Echoes the text the module sent | Rendered from the store: `cooldown_active` can be `-1`; a field past the end of the sent record is 0 where Perl omits it | Records are stored per metric (SPEC §7.1). |

Other differences that SPEC names:

| Behaviour | Perl | Server X | Why |
| :-- | :-- | :-- | :-- |
| User names | Drupal 7 rules | Same rules (1 to 60 characters; spaces, `@ + _ . ' -` and non-ASCII allowed) | Imported names stay as they are. |
| Vehicle ids | Anything Perl stored | 1 to 32 characters; no whitespace, `,`, `/`, `+`, `#`, control character; not `*` | Must work on every wire. `import-perl` skips others (`invalid_vehicle_id`). |
| `+` in an id or name | Raw | `%2B` in an MQTT topic, in a v1 query and in a REST path | `+` is an MQTT wildcard. |
| Passwords stored | Drupal `$S$` hash | Argon2id. A `$S$` hash is replaced at the first successful login on any interface | Stronger hashing. |
| Plain-text passwords | `AuthDbSimple` could hold them | Not imported. Send a password reset | Owner decision. |
| Drupal site | Needed | Retired at cut-over. No sync, no `--update` | Owner decision. |
| Auto-provisioning (`AP-C`) | Present | The connection is closed. `ovms_autoprovision` is not imported | Never used. |
| `/mqapi` and `/file` | Served | Not served. `POST /mqapi/*` is 404 | An external Mosquitto fails closed. |
| SMS | Telephone field only | Same: the number is kept as free text. No SMS is sent or received | Out of scope. |
| Vehicle cap per user | None | None by default (`limits.vehicles_per_user = 0`) | Perl parity. |
| Small approved deltas on MP | See SPEC §25 decision 18 | A 15 s wait for the first line; a rule on client-token length and replay; 250 ms record batching; prepared `P` text to apps; `c<code>,1` at once when no module is online | None breaks a client. |
| Command timeout, one command at a time per MP module | 30 s, one at a time | Same | Kept. |
| Module records | Written to the database on every message | Written behind: dirty rows every 10 s, at once when the module drops, and at shutdown | At most 10 s of changes (5 minutes of time-only refreshes) lost on a crash. |
| Units | Module's own units | Same on MP and v1. MQTT and HTTP v2 are always km | G-UNITS. |
| `ET` and `EM` (paranoid) | Relayed unread | Same. The server never decrypts. v1 answers 502 for such a record | G-PARANOID. |
| Push credentials | `.pem` and API key | APNs `.p8` and an FCM service account | New push code. |
| Groups | Global, in memory | Same | Kept. |
| Email notification targets | Usable at once | Need a confirmation link. **Imported ones are verified** | Owner decision 2026-12-17. Unverified targets are deleted after 7 days. |
| Changing a vehicle's owner | Done in Drupal | Keeps the car: metrics, records, history, push registrations and MQTT retained state move. The module's sessions close and it reconnects by itself | Decision 22. |
| History default | Stored by default | Off when `[history] backend` is absent. **The sample config sets `sqlite`**, so a first install has history | Decision 22. Check your own config. |
| Module record log | Every record, 24 h | `history.log_records_seconds` = 86400 (same default), but the location record `L` is not logged: no location history | G-LOGHIST, SPEC §33.6. |
| Utilisation rows | Expire at the next UTC midnight | Kept 90 days | Owner decision. |
| History limits | None | Lifetime 365 days and 1,000,000 rows per vehicle by default (`0` = off) | Owner decision. |

## 4. Upgrading from the Perl server

The full steps are in [migrate-from-perl.md](migrate-from-perl.md). The short path:

1. Install this server ([install.md](install.md)). Put Apache in front on the same host if you want one front door ([apache.md](apache.md)).
2. Stop this server. Make a read-only database account on the Perl database. Put its password in a mode 0600 file.
3. Run `ovms-server-x import-perl ... --dry-run`. Read the report.
4. Run it for real. Run it again: the second run imports nothing.
5. Start the server. Sign in with a Perl password. Connect a module with its old password.
6. Point modules and apps at this server. Retire the Drupal site.

Imported: users (not admins), vehicles with module passwords (any length), API tokens (hash only), push registrations, the last record of each type per car, email targets (as verified), and history only with `--history`.

Not imported: `ovms_autoprovision`, the columns `userpass`, `cryptscheme`, `v_server`, `couponcode`, groups, plain-text passwords, any non-`$S$` hash (the user gets no password; send a reset).

If two Perl owners share a vehicle id, the first (lowest owner id) is kept. The second car and its push and record rows are skipped and reported as `vehicle_id_taken` and `owner_skipped`. Give the other car a new id.

The command is idempotent and never writes to the Perl database. It does not detect a running server. Stop it first.

## 5. Requirements and platforms

| Item | State |
| :-- | :-- |
| macOS arm64 | Built, packaged and run here. Verified. |
| Linux x86_64 and aarch64 (musl), Windows zip | Release workflow written. Not run. The repository is local only. |
| SQLite | Verified. |
| MariaDB | Verified (core and history, over TLS). |
| MySQL 8.0 | Deferred. |
| Docker | Deferred. |
| Source build | Rust 1.94 or newer. |

## 6. Known limits and open items

- **No device check yet.** Real modules and phone apps have not been tried. This waits for the public Apache host. Load tests use simulated clients.
- **Not verified on this Mac:** GitHub CI and release workflows, the systemd unit (`MemoryDenyWriteExecute`, `SystemCallFilter`), the `fail2ban` files (checked by replaying log lines only), the Linux install steps, the Apache steps and the cross builds.
- **Not verified with real services:** Google OIDC, APNs, FCM, a real passkey authenticator in a browser. Real push is not available in this release. Leave `[push_*]` as it is.
- **`import-perl` has not been run on a real Perl database.** It is tested on a throwaway Perl schema on MariaDB (22 tests).
- **Load-sensitive test.** `hash_queue_serves_1000_waiters_inside_the_wait` (`crates/ovms-auth/tests/auth.rs`) can fail when the machine is busy. Run it alone.
- **`vehicles.list` subscription.** It does not include vehicles created after the subscribe. The web UI subscribes again. The server fix is in the next stage.
- **History writer on MariaDB (fixed).** A re-run of the MariaDB soak dropped many history records and hit deadlocks. Round A15 changed the writer: batched multi-row writes, up to 8 writers, one batched utilisation flush a minute, READ COMMITTED, one retry on deadlock, `history.queue_records` and `history.drain_seconds`, and a loss count at shutdown. The 30-minute 10,000-client MariaDB soak after the fix dropped 0 records with 0 deadlocks (RSS +3.3 %, MP app p50/p99 252/258 ms); the SQLite soak dropped 0 (RSS +5.0 %).
- **Fuzzing was removed** from the release (owner, 2026-12-17). It ran clean before that.
- **Accepted without a fix:** no per-session line rate on MP; one Argon2 hash per failed login, bounded by the per-source limit.
- **Decisions waiting for the owner:** decision 22 (first-user findings) and the stage 3 decisions 18 to 20 are built as written and marked pending in SPEC §24 and §25.

## 7. Load and test numbers

Final gate. `tools/ci-local.sh` full replay on a clean worktree at head `af167ea`, 2026-12-18: 20 steps passed, 0 failed, 0 skipped.

| Run | Result | Report or log |
| :-- | :-- | :-- |
| `tools/ci-local.sh` (web, cargo build and release, clippy, cargo test, rmqtt fork, msrv, cargo audit, cargo deny, npm audit, api-docs, smoke, e2e SQLite, loadgen smoke, e2e MariaDB, package, golden replay, golden live, mysql, dev-cert) | 20 passed, 0 failed, 0 skipped | `tools/ci-local.sh` output |
| cargo test | 79 suites: 751 passed, 0 failed, 9 ignored | `ci-local` step |
| Audit | `cargo audit`: 0 vulnerabilities in 604 crates (with the documented ignores) | `ci-local` step |
| SQLite | e2e 127 passed, 0 failed, 1 skipped (passkey browser ceremony); log gate PASS | `checks/e2e.sh --db sqlite` |
| MariaDB | e2e 127 passed, 0 failed, 1 skipped (same); log gate PASS | `checks/e2e.sh --db mysql` |
| e2e | 127 / 0 / 1 on both engines | as above |
| Web tests | 63 files, 461 tests passed | `ci-local` step |
| Golden | v1 bodies match Perl apart from the documented deltas (section 3) | `ci-local` golden replay and live |
| Soak, MariaDB (10,000 clients, 30 min, build `08f4c3c`) | 0 history records dropped, 0 deadlocks, RSS +3.3 % (peak 839 MB), CPU average 54 %, MP app p50/p99 252/258 ms | load report |
| Soak, SQLite (30 min) | 0 dropped, RSS +5.0 % | load report |
| First-user walkthrough | Passed on a fresh tarball with the sample config and unmodified Perl demo clients, after rounds W12 to W15 and A16 | decision 22 |

For comparison, the last full runs before the stage 4 web and parity work (build `1fa305e`, 10,000 simulated clients, server and load generator on one Mac): cold start 50 s; p50/p99 MP app 252/258 ms, WebSocket 2/8 ms, v1 0/7 ms; no disconnects in the 30-minute soaks; RSS peak about 800 MB; restart storm 95 % back in 11 s.
