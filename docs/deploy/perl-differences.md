# Differences from the Perl server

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
