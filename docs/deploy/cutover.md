# Production cutover: Perl server and Drupal to ovms-server-x

This page moves www.openvehicles.com and api.openvehicles.com from the Perl OVMS server and Drupal 7 to ovms-server-x, with Apache 2.4 in front. It is a runbook: do the steps in order, and do not go on until the check under a step passes.

**Status.** Nobody has run this page on production. The commands were written from the SPEC (sections 12, 18, 26.11, 27, 29), the other pages in this folder and the dev host notes. Rehearse it on dev first (section 3). Replace the planning times in section 5 with the times you measure there.

**What is decided (owner, 2026-12-20).**

1. The cutover uses a **fresh dump** of the live Perl and Drupal database, taken after both are stopped. The 18 December snapshot is not used.
2. Push secrets (the APNs key and the FCM credentials file) live outside the code and deploy tree, in `/etc/ovms-push/` (owner `ovms-server-x`, directory 0700, files 0600). The packaged unit has `ProtectHome=yes`, so a path under `/home` cannot be read. A deploy replaces the config file and nothing else.
3. The v1 limits equal the Perl limits: the values of the `[httpapi] ratelimit_http_*` keys of the production Perl config file, or the Perl defaults for a key that is absent (section 2.3, and the T-7 step "v1 limits").
4. The whole cutover is rehearsed on dev (dev.openvehicles.com) first.
5. Production builds from source on the host, as dev does. There is no rpm.
6. The old ports 6868 and 6869 stay open, served by Apache (SPEC 27.5).
7. **Production is a different host from the current one.** The dev host stays for development. The old host stays up as the rollback target. DNS changes at the cutover, so the TTL lowering stays (T-7).
8. **Both stores are MariaDB.** The core store is `[core_db] backend = "mysql"`. History is in its own database on the same MariaDB server (for example `ovms_history`), with `[history] backend = "mysql"`. Dev differs (SQLite history); the rehearsal must use MariaDB for both.
9. The cleanup runs on a scratch restore of the fresh dump. The live Perl database stays untouched, for rollback. The script is `tools/ovms-cleanup.sh` of this repository.
10. Old Drupal `/support/…` links get **no redirect at all**. The `/support` rule of SPEC 27.3 is not applied (SPEC 27.3 still lists it; see section 8).
11. SELinux: label the ports, and do not turn on `httpd_can_network_connect`.
12. The demo car is on at launch.
13. The first start (C7) creates the `admin` account before the import.
14. Mosquitto, which holds 1883 and 8883 today, is stopped and disabled at the cutover.
15. **Two phases.** The downtime window moves only the owners and the cars (`import-perl` without `--history`). The server then goes live. The forum import and the history import run afterwards, while production is live (section 2.6).

## 1. Names to fill in

Write the real value next to each name before the rehearsal. Every later step uses these names in CAPITALS.

| Name | Meaning | Value |
| :-- | :-- | :-- |
| `OLD_HOST` | The current production host: Perl server, Drupal, Mosquitto. It stays up as the rollback target | |
| `OLD_IP4`, `OLD_IP6` | Its public addresses (DNS goes back to them on rollback) | |
| `PROD_HOST` | Host name of the **new** production machine (ssh and prompt) | |
| `PROD_IP4`, `PROD_IP6` | Public addresses of the new host (needed for `Listen` on 6868, and for DNS) | |
| `WWW_HOST` | `www.openvehicles.com` | |
| `API_HOST` | `api.openvehicles.com` | |
| `APEX_HOST` | `openvehicles.com` | |
| `PERL_SERVICE` | systemd unit (or init script) of the Perl server on `OLD_HOST` | |
| `MQTT_SERVICE` | The Mosquitto unit on `OLD_HOST` that holds 1883 and 8883 | |
| `LIVE_DB` | Live database on `OLD_HOST` that holds the `ovms_*` tables and the Drupal tables. The cleanup script's default name is `openvehicles` | |
| `SCRATCH_DB` | Restored copy of the dump, for example `openvehicles_cutover`. Both imports read it | |
| `DB_HOST` | MySQL host of `SCRATCH_DB` (open question 1) | |
| `DRUPAL_ROOT` | Drupal document root on `OLD_HOST` | |
| `DRUPAL_FILES` | `sites/default/files` under `DRUPAL_ROOT` | |
| `OTA_DIR` | Directory that serves `/firmware/` and `/plugins/` on `API_HOST` today (on `OLD_HOST`). It is copied to the new host (T-5) | |
| `ACME_WEBROOT` | A directory Apache serves under `/.well-known/acme-challenge/` | |
| `CUT_DIR` | Private work directory, `/root/ovms-cutover` (mode 0700), on each host that needs one | |
| `IMPORT_DIR` | Work directory the service user can read, `/var/tmp/ovms-cutover` (owner `ovms-server-x`, mode 0700), on the new host | |
| `PUSH_DIR` | `/etc/ovms-push/` on the new host (section 2.2) | |
| `SRC_DIR` | Source tree on the new host, for example `/opt/ovms-server-x` | |

The install layout is the one of [install.md](install.md): binary `/usr/local/bin/ovms-server-x`, config `/etc/ovms-server-x/ovms-server-x.toml`, data `/var/lib/ovms-server-x/data/`, unit `ovms-server-x`. Dev differs: it runs a user service from `~/ovms-server-x` with the config `ovms.toml` beside the tree. Translate paths when you rehearse.

## 2. Prerequisites

### 2.1 What must be true before T-minus starts

- A dev release candidate that passed the gate: `cargo build --release --locked -p ovms-server-x --features ovms-server-x/site,ovms-server-x/forum,ovms-server-x/support` and the tests.
- `ovms-server-x --version` of that build ends in `+site +forum +support` (SPEC section 18).
- Mail checklist done on dev: `plan/stage-6/mail-checklist.md` in the orchestrator workspace (`~/Documents/Hermes-OVMS/plan/stage-6/`; the orchestrator writes it; SPEC section 29, decision 10). It is not in this repository.
- Push tested on dev with real devices: APNs (done 2026-12-20) and FCM (the owner rechecks; **not yet confirmed**).
- A real module connected to dev over 6870 with the RSA certificate (see T-3, item 4).
- The build has the `forum` feature (`import-drupal-forum` exists only there) and the live import flags: `ovms-server-x --help` lists `import-perl ... --history-only` and `import-drupal-forum ... --live`.

### 2.2 Push secrets

- `PUSH_DIR` holds the APNs `.p8` key and the FCM service-account JSON. It is outside `SRC_DIR` and outside `/etc/ovms-server-x/`, so no deploy touches it.
- On dev it is `~/ovms-push/`: directory mode 0700, files mode 0600.
- On production it is `/etc/ovms-push/` (owner `ovms-server-x`, directory 0700, files 0600), because the packaged unit has `ProtectHome=yes` ([systemd.md](systemd.md)) and cannot read `/home`. Owner decision.
- The config names the files: `[push_apns] key_file`, `key_id`, `team_id`, `bundle_id` and `[push_fcm] credentials_file` (SPEC section 12; `ovms-server-x.sample.toml` lines 239 to 256). A secret file readable by group or other gives a WARN, or stops the server with `strict_secret_perms = true`.
- Copy the files from dev by a private route. Do not commit them, mail them or put them on the command line.

### 2.3 Limits

These keys go into `[limits]` of the production config. Names are from `ovms-server-x.sample.toml` and SPEC sections 8.3 and 14.

| Key | Value | Source |
| :-- | :-- | :-- |
| `v1_rate_burst` | `V1_BURST` | The `ratelimit_http_burst` value of the live Perl config (T-7, "v1 limits"). Perl default 120 |
| `v1_rate_per_minute` | `V1_PERMIN` | `ratelimit_http_permin` of the same file. Perl default 60 |
| `v1_rate_max` | `V1_MAX` | `ratelimit_http_max` of the same file. Perl default 240 |
| `mp_idle_module_seconds` | 960 | Key: sample line 402. SPEC 8.1 (line 479): module 16 min |
| `mp_idle_app_seconds` | 1200 | Key: sample line 405. SPEC 8.1: app 20 min |
| `mp_idle_batch_seconds` | 300 | Key: sample line 408. SPEC 8.1: batch 5 min |

The v1 values are the Perl limits (owner decision). Fill `V1_BURST`, `V1_PERMIN` and `V1_MAX` from the T-7 step before the config is written. Dev has 12, 3 and 24, which the owner set there as production values. The live Perl file decides.

Not confirmed:

- The SPEC does not list the three `mp_idle_*` key names in section 12 or 14. Only the sample has them.
- The owner's Perl names `timeout_car`, `timeout_app` and `timeout_svr` do not appear in the SPEC or the repository. Car is the module and app is the app. That `timeout_svr` equals the batch value is my reading.
- 127.0.0.1 is exempt from the v1 limit (sample line 459). Apache is on 127.0.0.1, but the server limits the address from `X-Forwarded-For`, so clients are limited one by one (SPEC 14, 8.3).

### 2.4 Production config

Start from `ovms-server-x.sample.toml`, as [install.md](install.md) step 5 says, and set at least the keys below. Everything else keeps its default. `config.md` explains each key.

```toml
[server]
trusted_proxies = ["127.0.0.1/32", "::1/128"]
strict_secret_perms = true

[http]
listen = "127.0.0.1:6868"
tls_listen = ""
public_url = "https://www.openvehicles.com"
redirect_to_https = false
ui_path = "/"

[tls]
chain_file = "/etc/ovms-server-x/ovms-chain.crt"
key_file = "/etc/ovms-server-x/ovms.key"

[core_db]
backend = "mysql"
url = "mysql://ovms@127.0.0.1/ovms"
password_file = "/etc/ovms-server-x/db-password"

[history]
backend = "mysql"
url = "mysql://ovms@127.0.0.1/ovms_history"
password_file = "/etc/ovms-server-x/db-password"

[push_apns]
key_file = "/etc/ovms-push/APNS_KEY_FILE.p8"
key_id = "APNS_KEY_ID"
team_id = "APPLE_TEAM_ID"
bundle_id = "com.openvehicles.ovms"

[push_fcm]
credentials_file = "/etc/ovms-push/FCM_CREDENTIALS_FILE.json"

[limits]
v1_rate_burst = V1_BURST
v1_rate_per_minute = V1_PERMIN
v1_rate_max = V1_MAX
mp_idle_module_seconds = 960
mp_idle_app_seconds = 1200
mp_idle_batch_seconds = 300
push_reminder_days = 0
push_remove_days = 0

[democar]
enabled = true
owner = "ovms-demo"
public = true
```

Notes:

- `V1_BURST`, `V1_PERMIN` and `V1_MAX` are placeholders for numbers. Replace them. The file does not parse with them.
- The values of `server.trusted_proxies`, `http.listen`, `http.tls_listen`, `http.public_url`, `redirect_to_https` and `tls.*` follow SPEC 27.3 and 27.5. A change of a listen address needs a restart (SPEC 12).
- The sample leaves `v2.listen`, `v2.tls_listen`, `mqtt.listen` and `mqtt.tls_listen` at 6867, 6870, 1883 and 8883. SPEC 27.4 keeps them. Leave them.
- `[democar] owner`: the imported Perl user `demo` has a password, and SPEC section 16 forbids that user as the demo owner. Dev uses `ovms-demo`. The demo car is on at launch (owner decision). It is a visible fake car for every signed-in user.
- `[core_db]` and `[history]`: both are MariaDB (owner decision). Two databases, `ovms` and `ovms_history`, on one MariaDB server, one account `ovms` with all rights on both. The password is in a file named by `password_file`, never in the URL. A loopback MariaDB without TLS needs `ssl-mode=disabled` in the URL (sample line 117); the default is `ssl-mode=required`. A change of the engine or the URL is refused by a reload (SPEC 12). [backup.md](backup.md) says MariaDB 10.6 or newer; MySQL 8.0 is not supported as the server's own store. The key names are those of SPEC 12 and the sample (`backend`, `url`, `password_file`, `max_connections`). Whether one `password_file` may serve both sections was not checked in the code; use two files if the server complains.
- `[mail]`: set `from`, `smtp_host`, `smtp_port`, `smtp_tls`, `username` and `password_file` to the production relay (site-specific). With an empty `smtp_host` registration is closed. In the rehearsal use `transport = "sink"` (SPEC 12), so imported users never get mail.
- `push_reminder_days` and `push_remove_days` are `0` for the cutover. The import keeps the old dates of the push registrations, so with the defaults (90 and 100) the first start sends a reminder to every phone that has not opened its car for 90 days, before anybody knows whether the server stays. Section 7 turns them on.
- The password files of the MariaDB account and the SMTP relay are secrets: files, mode 0600, never in the config.

### 2.5 The cleanup script

`tools/ovms-cleanup.sh` is in this repository (owner decision). It is in `SRC_DIR/tools/` on the new host after the copy of T-7. Copy it to wherever the scratch database is reachable with a `mysql` client (open question 1), and compare its `sha256sum` with the repository file.

What it does (read from the script):

- It needs the `mysql` and `mysqldump` clients and a login in `~/.my.cnf`. `DB` names the database (default `openvehicles`). The header says MySQL 8.4 and MyISAM tables. The script refuses a `DB` that starts with `-`, because `mysql` would read it as an option.
- Without `--apply` it prints counts and changes nothing.
- With `--apply` it first dumps five tables (`ovms_cars`, `ovms_historicalmessages`, `ovms_notifies`, `ovms_carmessages`, `ovms_apitokens`) to `ovms-cleanup-backup-DATE.sql.gz` in the current directory (mode 0600), with `mysqldump --lock-tables` (the tables are MyISAM). It checks the backup (`gzip -t` and a size check) and stops with an error, before any delete, if the check fails. The backup holds API tokens and vehicle passwords in clear. Move it off the host or delete it after the cutover. If you add `-u` or `-p` options for `mysql`, never put a password there; use `~/.my.cnf`. Then it marks vehicles deleted that have been silent and unchanged for 365 days, deletes history of deleted or missing vehicles, expired history, last-value rows of missing vehicles, push registrations not updated for 90 days, and API tokens beyond the newest 5 per owner, application and purpose. Deletes run in batches of 10,000 rows. It ends with `OPTIMIZE TABLE`.
- SPEC section 18 (line 1519) and section 28 decision 28 say this cleanup is done in the Perl database before the import. By the owner's decision it runs on the scratch restore of the fresh dump, so the live database stays untouched (section 6, rollback). The result is the same for the import.

### 2.6 Phases

**Phase 1: the downtime window.** It moves the owners and the cars only. `import-perl` runs **without `--history`**: users, vehicles, API tokens, push registrations and the last known records. Then the server starts, Apache starts, DNS changes and the checks of C15 run. Steps C0 to C4, C6 to C10 and C12 to C17 of section 5. The forum is empty and the history is empty until phase 2. Modules and apps work.

**Phase 2: while production is live.** The forum import (with the Drupal files and the redirect map) and the history import.

Phase 2 uses the live modes of the importers (SPEC 26.14, "Live imports"). Both run against the running server and take no store lock; they are safe by their own rules:

- `import-perl --history-only` never writes the core store, runs no core migration, and only reads the vehicle mapping that phase 1 imported. It writes batches of at most 1000 rows and pauses `--batch-pause-ms` (default 50) between them. A re-run inserts no duplicates. It is the history store only, so it can be repeated or interrupted.
- `import-drupal-forum --live` refuses (exit 1, nothing written) if the forum holds a thread or category that an earlier run of this import did not create. It must therefore run **before** any live user writes in the forum, and before an admin adds a category. While it runs, set `[forum] notice` so users see a banner; clear it afterwards. At the end it sends `SIGHUP` to the server, so the imported categories are served without a restart.

Without `--live` or `--history-only` the commands are for a stopped server, and they do not detect a running one. Do not use the plain forms in phase 2.

## 3. Rehearsal on dev

Do the whole of section 5 on dev with the same dump method, in the same order. Only the items below differ. Do the rehearsal at least once with a stopwatch, and once more after any change to this page or to the build.

| Item | Production | Dev rehearsal |
| :-- | :-- | :-- |
| Source of the dump | The live host, after Perl and Drupal are stopped | The live host as well, taken in a quiet hour with the Perl server **running**. The dump is not consistent with a running MyISAM database. That is acceptable for a rehearsal. Mark the timing as "not stopped" |
| Perl server and Drupal | Stopped (C2, C3) | Not touched. Never stop the live Perl server for a rehearsal |
| DNS and ports | Production names change address at C14. Ports 6867 to 6870, 1883, 8883 | `dev.openvehicles.com` only. No DNS change. No device is told to use dev, except the owner's test module |
| Starting state | Empty new store | Make it empty first (below) |
| Stores | MariaDB for core (`ovms`) and history (`ovms_history`), `[history] backend = "mysql"` | Dev has SQLite history today. Switch dev to MariaDB history for the rehearsal, so it tests what production runs |
| Hosts | New host, old host stays up | Dev is its own host. DNS is not changed. The old-host steps (C1 to C4) run against the live host in read-only form only, as the first row says |
| Mosquitto | Stopped and disabled on the old host (C2) | Not touched |
| Demo car | On | On |
| Mail | Production relay | `[mail] transport = "sink"` |
| Push | Production keys | Dev keys from `~/ovms-push/`. Imported push registrations exist, but modules do not connect to dev. **Set `push_reminder_days = 0` and `push_remove_days = 0` before the first start after the import.** Otherwise the server reminds the owners of old registrations by itself, on their real phones. Do not send an admin broadcast from dev either: it goes to the same phones. With that, nothing is sent except your tests |
| Service | System unit `ovms-server-x` | User service `ovms-server-x` (`systemctl --user`, `XDG_RUNTIME_DIR=/run/user/UID`) |
| Config | `/etc/ovms-server-x/ovms-server-x.toml` | `~/ovms-server-x/ovms.toml`. Its limits are 12, 3 and 24; use the numbers of the T-7 step instead (backup `ovms.toml.bak-20261220`) |
| Build | `SRC_DIR` | `~/ovms-server-x`, deployed with `plan/stage-5/deploy-dev.sh` |

Empty the dev store before a rehearsal. This destroys the dev data, which is a copy:

1. Stop the dev service: `systemctl --user stop ovms-server-x`.
2. Move the data directory away (`~/ovms-data`, mode 0700 kept) and the sqlite files with it. Keep the old one until the rehearsal has passed.
3. Drop and recreate the MariaDB databases `ovms` and `ovms_history` (account `ovms`).
4. Copy `ovms.toml` to `ovms.toml.pre-rehearsal`.
5. Start once to make `admin` (C7), as in production.

Extra rehearsal checks that production cannot do before the cutover:

1. **Certificate on 6870.** A real module connects over TLS with the RSA certificate. Dev serves RSA 2048 from the Let's Encrypt chain (YR2, Root YR, ISRG Root X1). That a module's trust store accepts it is unconfirmed.
2. **SELinux** (T-5, item 3): label 6868 and 6869 `http_port_t`, leave `httpd_can_network_connect` off, and check that Apache listens and proxies. The owner decided this; if it fails, stop and ask. The current dev host uses the boolean, so test on a dev state with the boolean off (`sudo setsebool -P httpd_can_network_connect 0`).
3. **Redirect map and rewrite rules:** every row of section 5, step C15 and P3, with real map lines. Also: Apache re-reads a changed `txt:` map file with no reload (section 4.1, item 3).
4. **Load through Apache:** run `tools/loadgen` against dev through Apache, to the caps of SPEC section 14 (1500 HTTP, 1000 WebSocket). SPEC 27.2 requires this check before the cutover. Apache `MaxRequestWorkers` must cover both (2500; `rocky-dev-host.md` step 5.4 has `ServerLimit 100`, `ThreadsPerChild 25`, `MaxRequestWorkers 2500`).
5. **Rollback:** do section 6 once on dev against a dev copy of the old Apache config, so the sequence is known.
6. **Timings:** fill in the last column of section 5.
7. **Phase 2 on dev:** run P1 to P4 of section 5 against the running dev server, with the same flags. Time the forum import and the history import, and look at the load the history import puts on the dev MariaDB (adjust `--batch-pause-ms` if needed).

Pass criteria for the rehearsal: every check in section 5 passes, the import reports have no unexplained skip, a second run of both imports creates nothing, and phase 1 (C2 to C16) fits in the window.

## 4. T-minus checklist

### T-14 days

1. Owner picks the window and the people on call. Choose a window with few connected vehicles (read the connections per hour from the Perl log).
2. Answer the open questions in section 9.
3. Build the release candidate on the new host (T-7, item 1) or on dev first.

### T-7 days: DNS (lower the TTL, do not change)

1. Lower the TTL of `WWW_HOST`, `APEX_HOST` and `API_HOST` records (A and AAAA) to 300 seconds. Do it a full old TTL before the window, or the old value stays cached.
2. Production is a different host (owner decision), so **DNS changes at the cutover**, at C14. Write the old addresses (`OLD_IP4`, `OLD_IP6`) and the new ones (`PROD_IP4`, `PROD_IP6`) in the table of section 1. The rollback puts the old ones back.
3. Check what the records point at now: `dig +short A WWW_HOST`, `dig +short AAAA WWW_HOST`, and the same for `API_HOST` and `APEX_HOST`. They must all point at `OLD_HOST`. Know where the zone is edited and who can do it in the window.
4. Modules and apps resolve `API_HOST` when they reconnect. A client that holds an old answer longer than the TTL stays on `OLD_HOST`, where the Perl server is stopped, and retries. Keep the low TTL until the post-cutover checks are done, then raise it.

### T-7 days: v1 limits (read the live Perl config)

The v1 limits equal the Perl limits (owner decision). The Perl server reads them from its config file, section `[httpapi]` (`ApiHttp.pm:129-131` and `161-175`).

1. On `OLD_HOST`, find the Perl config file (`ovms_server.conf`; the path is site-specific). Print only the `[httpapi]` section, because the file holds other secrets:

   ```sh
   sudo awk '/^\[/{p=($0=="[httpapi]")} p' PERL_CONF
   ```

2. Map the keys. A key that is absent has the Perl default.

   | Perl key (`[httpapi]`) | Perl default | ovms-server-x key (`[limits]`) |
   | :-- | :-- | :-- |
   | `ratelimit_http_burst` | 120 | `v1_rate_burst` (one to one: the allowance an address starts with) |
   | `ratelimit_http_permin` | 60 | `v1_rate_per_minute` (one to one: Perl adds it to the allowance every 60 s) |
   | `ratelimit_http_max` | 240 | `v1_rate_max` (one to one: the top the allowance regains to) |
   | `ratelimit_http_delay` | 20 | none. Perl holds an over-limit request for this many seconds and then answers 429. The server answers 429 at once with `Retry-After` (SPEC 8.3) |
   | `ratelimit_http_expire` | 300 | none. Perl forgets an idle address after this many seconds. The server forgets it after 5 idle minutes, fixed (SPEC 8.3). It matches only when the file has 300 |

   The owner's text names `burst`, `delay` and `expire`. The Perl code has two more keys, `permin` and `max`, read in the one-minute ticker (`ApiHttp.pm:161-175`). Those two map to `v1_rate_per_minute` and `v1_rate_max`. `delay` and `expire` do not map to any key. If the live file sets `delay` or `expire` to something other than 20 and 300, write the difference down for the owner: the server cannot follow it.
3. Write the three numbers into the table of section 2.3 and into the `[limits]` block of section 2.4. Dev has 12, 3 and 24, which the owner set there as production values. If the live file has other numbers, the live file wins, and tell the owner.
4. If a script of an old client polls faster than these allow, it gets 429 after the cutover. Section 7 item 7 says where to look.

### T-7 days: build on the new host

1. Install the build tools as `rocky-dev-host.md` steps 1 and 2 say (Rust toolchain at MSRV 1.94 or newer, Node.js, `gcc`, `openssl-devel` or what the build asks for). That page was not verified on Rocky; read the errors first.
2. Copy the repository files (not `.git`, not `target/`) to `SRC_DIR` on the host, the way `plan/stage-5/deploy-dev.sh` does: `git ls-files -z --cached --others --exclude-standard | rsync -a --from0 --files-from=- ./ PROD_HOST:SRC_DIR/`. Write `SOURCE.txt` with the commit. The copy includes `tools/ovms-cleanup.sh`.
3. The host has no `.git`, so give the build the date and describe, as the dev script does: set `OVMS_GIT_DATE` (UTC commit date, `YYYYMMDD`) and `OVMS_GIT_DESCRIBE` (`git describe --always --dirty`).
4. Build: `cargo build --release --locked -p ovms-server-x --features ovms-server-x/site,ovms-server-x/forum,ovms-server-x/support`. (The owner's line has no `-p`; the dev script has it. Both build the same binary.)
5. The web UI is built by `build.rs`. A build that printed `UI build skipped` has no real UI. Check: `grep -q "UI build skipped" web/dist/index.html && echo PLACEHOLDER`. It must print nothing.
6. Check the binary: `SRC_DIR/target/release/ovms-server-x --version`. You should see `5.0.` and the date, a hash, and `+site +forum +support`. Do not install it over a running service yet.
7. Install it under the final name but not into service: `sudo install -m 0755 SRC_DIR/target/release/ovms-server-x /usr/local/bin/ovms-server-x`. Nothing runs it until C7.

### T-7 days: certificates (RSA)

Modules on 6870 and 8883 need an RSA certificate (SPEC 27.2, owner 2026-12-20). One certificate covers `WWW_HOST`, `APEX_HOST` and `API_HOST`.

DNS still points at `OLD_HOST`, so a webroot (HTTP) challenge run on the new host fails. Open question 2 asks which way to take. In both ways the key is RSA:

1. **Way A, DNS challenge on the new host.** Use the certbot plugin of the DNS provider, if there is one (check `certbot plugins` and the provider's name):

   ```sh
   sudo certbot certonly --dns-PROVIDER --cert-name WWW_HOST \
     --key-type rsa --rsa-key-size 2048 \
     -d WWW_HOST -d APEX_HOST -d API_HOST
   ```

   `--dns-PROVIDER` and its credentials file are site-specific. Renewal then works on the new host with no change at the cutover.
2. **Way B, issue on `OLD_HOST`, copy.** On `OLD_HOST` Apache answers port 80 for all three names. Issue there with the webroot method (`ACME_WEBROOT` is a directory the old Apache serves under `/.well-known/acme-challenge/`), then copy `/etc/letsencrypt/{live,archive,renewal}` for this name to the new host by a private route. The copy holds the private key. After the DNS change (C14) re-issue once on the new host with the webroot method and the same `--cert-name`, so renewal works there and the deploy hook finds its lineage:

   ```sh
   sudo certbot certonly --webroot -w ACME_WEBROOT --cert-name WWW_HOST \
     --key-type rsa --rsa-key-size 2048 --force-renewal \
     -d WWW_HOST -d APEX_HOST -d API_HOST
   ```

   `--force-renewal` is for certbot 2.x; check `certbot --help certonly`. Not tested.
3. Check the key type: `sudo openssl x509 -in /etc/letsencrypt/live/WWW_HOST/cert.pem -noout -text | grep 'Public Key Algorithm'`. You should see `rsaEncryption`.
4. Install the deploy hook of [apache.md](apache.md) (section "Certificates", step 4), with these changes: `live=/etc/letsencrypt/live/WWW_HOST` and `httpd` in place of `apache2`. It copies the chain and key to `/etc/ovms-server-x/ovms-chain.crt` and `ovms.key` (owner `ovms-server-x`, mode 0600) and reloads both services. Create `/etc/ovms-server-x/` first as [install.md](install.md) step 5 does, and the service user (step 3).
5. Run the hook once by hand. Its `systemctl reload ovms-server-x` line may fail while the service does not exist; the file copy has happened by then.
6. `sudo certbot renew --dry-run` and `systemctl list-timers | grep certbot`. A dry run does not call deploy hooks, so also test the hook by hand after the cutover (post-cutover item 8). With way B the dry run fails until the re-issue after C14.

### T-5 days: Apache, SELinux, firewall (prepare, do not activate)

The new host has no old Apache config to save. Check what it has (`ls /etc/httpd/conf.d/`) and what else runs on `OLD_HOST`'s Apache that is not Drupal or the OTA files (open question 4).

1. Write the Apache config to `CUT_DIR/apache/ovms.conf`, **not** to `/etc/httpd/conf.d/`. Section 4.1 says where it is. Apache must not start before the server is up (C13).
2. Copy the OTA files from `OLD_HOST` to `OTA_DIR` on the new host (the `firmware/` and `plugins/` trees, for example with `rsync -a`), and set the SELinux label: `sudo restorecon -R OTA_DIR`. Modules fetch them from `API_HOST` on 80 and 443 with no redirect (SPEC 27.4). Check one file after C14 (C15, item 15).
3. **SELinux (owner decision: label the ports, no `httpd_can_network_connect`).** Apache must listen on 6868 and 6869, and connect to the server on 127.0.0.1:6868. Give both ports the `http_port_t` type: `sudo semanage port -a -t http_port_t -p tcp 6868` and the same for 6869 (use `-m` if the port has a type already). Port 6868 is both Apache's public port and the server's loopback port, so one label covers the listening and the connecting side. Leave `httpd_can_network_connect` off: `getsebool httpd_can_network_connect` shows `off`. Check: `sudo semanage port -l | grep '^http_port_t'`. Never turn SELinux off.
   - This was **not verified** on Rocky: whether Apache may proxy to a port typed `http_port_t` with the boolean off. The rehearsal must show it (section 3). If it does not work, stop and ask the owner. Do not turn the boolean on without the owner. [rocky-dev-host.md](rocky-dev-host.md) step 5 uses the boolean on the dev host; the rehearsal on dev must try the labels alone.
4. **Firewall (firewalld).** Ports to be open in the window: 80, 443, 6867, 6868, 6869, 6870, 1883, 8883. Check what is open now (`sudo firewall-cmd --list-all`) and open the missing ones only at C14. `sudo firewall-cmd --permanent --add-port=6867/tcp --add-port=6868/tcp --add-port=6869/tcp --add-port=6870/tcp --add-port=1883/tcp --add-port=8883/tcp` then `--reload`. 6868 and 6869 are Apache's and open on purpose, for old clients (SPEC 27.5). The server's own HTTP listener is on 127.0.0.1 and not reachable from outside.
5. Apache worker limits: the file `ovms-mpm.conf` of `rocky-dev-host.md` step 5.4 (`ServerLimit 100`, `ThreadsPerChild 25`, `MaxRequestWorkers 2500`). `ServerLimit` and `ThreadsPerChild` need a restart, not a reload.
6. The new host's MariaDB server is installed and running, with the databases and the account of T-3, item 2.

### T-3 days

1. Configure the production config (section 2.4). Put the push files in `PUSH_DIR` (`/etc/ovms-push/`, directory 0700, files 0600, owner `ovms-server-x`).
2. Prepare the new store's databases on the new host's MariaDB: create the databases `ovms` and `ovms_history` and the account `ovms` with all rights on both, and the password file `/etc/ovms-server-x/db-password` (owner `ovms-server-x`, mode 0600). Do not start the server.
3. Create the read-only account for the imports on `SCRATCH_DB` (section 4.2) once the scratch database exists. The password goes into `/etc/ovms-server-x/perl-db.pass` on the new host (owner `ovms-server-x`, mode 0600), as [migrate-from-perl.md](migrate-from-perl.md) step 2 says.
4. A real module connects to **dev** over 6870 with the RSA certificate (rehearsal check 1). Do not go on without it.
5. Dry run of `import-perl` (without `--history`) and of `import-drupal-forum` (`--dry-run`, with `--live` to test its refusal check too), against a dump taken now, on a scratch database and a throw-away store. Read both reports. Fix what you can in the live Perl database ahead of time (for example the `invalid_vehicle_id` list in [migrate-from-perl.md](migrate-from-perl.md)). Check these names in the scratch copy: `SELECT name FROM ovms_owners WHERE LOWER(name) IN ('admin','demo','ovms-demo');`. The server makes the user `admin` at its first start. A Perl or Drupal user of that name is skipped as `username_taken`.

### T-1 day

1. Send the notice to users (date, window, what is down, what to do if a module does not come back).
2. Backup of everything on `OLD_HOST` that stays untouched: Perl config and code, the Drupal root, the Drupal files, crontabs, the Apache config, the old certificates, the Mosquitto config. Keep them on the host and off the host, encrypted.
3. Record the baselines (C0) for the post-cutover comparison.
4. Check that `systemctl status` shows no failed unit on either host, free disk space on the dump directories and the data directory (the dump is the size of the whole database), and that the clocks are right (`timedatectl`).
5. Rehearsal passed within the window (section 3). Go or no-go with the owner.

### 4.1 The Apache config

The one full copy of the Apache config is in [apache.md](apache.md), section "openvehicles.com: three hosts and the old ports". It follows SPEC 27.2 to 27.5. This page does not repeat it, so the two cannot drift apart.

1. Copy that block to `CUT_DIR/apache/ovms.conf` on the new host. Replace `WWW_HOST`, `APEX_HOST`, `API_HOST`, `PROD_IP4`, `PROD_IP6`, `ACME_WEBROOT` and `OTA_DIR` with the values of section 1.
2. There is no `/support` redirect (owner decision). The block has none.
3. The block reads the map `/etc/httpd/ovms-forum-redirects.map`. The map comes from the forum import, which runs in phase 2. Until then install an **empty** map file at C12, so Apache can read it: `sudo install -m 0644 /dev/null /etc/httpd/ovms-forum-redirects.map`. With no lines, `/node/…`, `/comment/…`, `/forum/<tid>` and old file URLs fall through to the listing rules at the end of the block. Replace the file in phase 2 (P3). Whether Apache re-reads a `txt:` map after the file changes with no reload is checked in the rehearsal.
4. Check it with `httpd -t` and in the rehearsal.

### 4.2 The scratch database (create at T-3)

Open question 1 asks where it lives. This page assumes `DB_HOST` is the MySQL server of `OLD_HOST`, because the dump comes from that server version and restores into it without changes.

1. On `DB_HOST` create the empty database `SCRATCH_DB` (same character set as `LIVE_DB`), and an account `ovms_ro` that has only `SELECT` on it, for the address of the new host only. Use an interactive `mysql` session so the password does not land in the shell history.
2. TLS: `import-perl` and `import-drupal-forum` connect with `ssl-mode=REQUIRED` (SPEC 18, 26.11). The MySQL server must offer TLS (`SHOW VARIABLES LIKE 'have_ssl';`; MySQL 8.4 enables it by default, a certificate is made at first start). A server without TLS cannot be used.
3. If `DB_HOST` is `OLD_HOST`, its port 3306 must be reachable from the new host, for that one address only. Close it after the imports are done (post-cutover item 12).

## 5. Cutover sequence

Times are planning allowances, not measurements. Overwrite them from the rehearsal. A row says what the step costs in outage time.

| Step | What | Host | Planning allowance | Measured on dev |
| :-- | :-- | :-- | :-- | :-- |
| C0 | Go or no-go, baselines | old | 15 min before the window | |
| C1 | Announce, Drupal offline | old | 5 min | |
| C2 | Stop and disable Perl and Mosquitto | old | 2 min | |
| C3 | Dump | old | 10 min | |
| C4 | Restore to scratch | DB_HOST | 15 min | |
| C5 | (moved to phase 2, P1) | | | |
| C6 | Cleanup script on the scratch copy | DB_HOST | 15 min | |
| C7 | First start (makes `admin`), stop | new | 3 min | |
| C8 | Backup of the empty store | new | 2 min | |
| C9 | `import-perl` dry run (no `--history`) | new | 5 min | |
| C10 | `import-perl` (no `--history`) | new | 10 min | |
| C11 | (moved to phase 2, P2) | | | |
| C12 | Apache config and empty map | new | 5 min | |
| C13 | Start ovms-server-x | new | 3 min | |
| C14 | Firewall, start Apache, DNS | new, DNS | 5 min + DNS time | |
| C15 | Verification | | 30 min | |
| C16 | Admin tasks | new | 10 min | |
| C17 | Go or stay | | decision | |
| P1 to P4 | Phase 2, while live | new | not in the window | |

Modules, apps and the website are down from C2 (old host stopped) to C14 (DNS changed), and for as long as a client holds the old DNS answer (the TTL is 300 s). Modules retry on their own. The window is the sum of the measured times plus half again, plus the time DNS needs.

Run the steps as a user with `sudo`. The table says on which host. Keep a log of start and end time of every step in `CUT_DIR/cutover.log`.

### C0. Go or no-go and baselines

1. Rehearsal passed, build installed, config in place, certificate valid, Apache config prepared, backups done, people on call (T-1 list).
2. Record the baseline of connected vehicles. On `OLD_HOST`, on `LIVE_DB`: `SELECT COUNT(*) FROM ovms_cars WHERE deleted=0 AND v_lastupdate > UTC_TIMESTAMP() - INTERVAL 1 HOUR;`. Write the number down, with the time.
3. Record the row counts: `ovms_owners`, `ovms_cars`, `ovms_apitokens`, `ovms_notifies` and the Drupal `node` and `comment` tables. C4 compares them.

### C1. Drupal offline

1. Put Drupal in maintenance mode and stop its cron, so nothing writes to its database. With drush: `drush --root=DRUPAL_ROOT vset maintenance_mode 1`. Comment out the Drupal cron line (crontab of the Drupal user). The exact commands are site-specific.
2. Check: `curl -sI https://WWW_HOST/ | head -3` answers `503`, or the maintenance page.

### C2. Stop Perl and Mosquitto on the old host

1. On `OLD_HOST`: `sudo systemctl stop PERL_SERVICE`. Also `sudo systemctl stop MQTT_SERVICE`: Mosquitto holds 1883 and 8883 today and is shut down at the cutover (owner decision).
2. Disable both, so a reboot of the old host does not bring them back while the new host serves: `sudo systemctl disable PERL_SERVICE MQTT_SERVICE`. The rollback enables them again.
3. Check the ports are free on `OLD_HOST`: `sudo ss -ltn | grep -E ':(6867|6868|6869|6870|1883|8883) '` prints nothing. The old Apache holds 80 and 443 only, and must not hold 6868 or 6869.
4. Check the last Perl and Mosquitto log lines show a clean stop.
5. Do not change anything else on `OLD_HOST`. It is the rollback target.

### C3. Fresh dump

1. On `OLD_HOST`: `sudo install -d -m 0700 CUT_DIR`.
2. Dump the whole live database, Perl and Drupal tables together. Both services are stopped, so the MyISAM tables are not written:

   ```sh
   ( umask 077; mysqldump --lock-tables --quick LIVE_DB | gzip > CUT_DIR/live-DATE.sql.gz )
   ls -l CUT_DIR/live-DATE.sql.gz
   gzip -t CUT_DIR/live-DATE.sql.gz && echo gzip-ok
   sha256sum CUT_DIR/live-DATE.sql.gz > CUT_DIR/live-DATE.sql.gz.sha256
   ```

   The tables are MyISAM, which has no transactions, so `--single-transaction` gives no consistent copy. `--lock-tables` does. The login comes from `~/.my.cnf` of the user, as in the cleanup script. Never add `-p` to the command: the password would show in `ps`. Mode must be `-rw-------`. Check the backup before any destructive step: `gzip -t` must print `gzip-ok`, and the size must be plausible (not a few hundred bytes; compare with the size of the data directory or the last dump). If either check fails, stop. Do not go on to C4 or C6. If `DB_HOST` is not `OLD_HOST`, copy the file to `DB_HOST` by a private route and compare the `sha256` file there.
3. The dump is `CUT_DIR/live-DATE.sql.gz` on `OLD_HOST`. It holds every user's data, API tokens and vehicle passwords in clear, and password hashes. Keep it in `CUT_DIR` (0700) while the cutover runs. It is the only copy of the state at the cutover besides the untouched live database on `OLD_HOST`. After the cutover is accepted and the rollback window is closed, move it off the host to encrypted storage, or delete it (`shred -u` is no use on a journalling file system; delete the file and the `.sha256`, and remove the copy on `DB_HOST` too).

### C4. Restore to the scratch database

1. On `DB_HOST`: `gunzip -c CUT_DIR/live-DATE.sql.gz | mysql SCRATCH_DB`
2. Compare the row counts of C0 item 3 between `LIVE_DB` and `SCRATCH_DB`. They must be equal.
3. The live database is not changed from here on (the rollback relies on it).

### C5. (moved to phase 2)

The Drupal files are copied in P1. Nothing in phase 1 reads them.

### C6. Cleanup script, on the scratch copy

1. Run it where the `mysql` client reaches `SCRATCH_DB`, from `CUT_DIR` (the backup file lands in the current directory). The script is `tools/ovms-cleanup.sh`; its `sha256sum` equals the repository file (section 2.5). Counts first: `cd CUT_DIR && DB=SCRATCH_DB ./ovms-cleanup.sh`.
2. Read the counts. Compare with the rehearsal. Surprises (far more stale vehicles than expected) stop the window; talk to the owner.
3. Apply: `DB=SCRATCH_DB ./ovms-cleanup.sh --apply`. The script prints `backup:` (after it has checked the file; a failed check stops it with an error and nothing is deleted), then one line per delete step, then `optimized`, then the counts again.
4. Check: the second set of counts shows 0 for every "to mark" or "removed" line, and `API tokens kept` is at most 5 per owner, application and purpose.
5. The live database is not touched. Check `LIVE_DB` row counts against C0 item 3 again.

### C7. First start (makes the admin account)

The server makes `admin` only when the user table is empty. Start it once before the import.

1. On the new host, check the config path and the files (`/etc/ovms-server-x/` mode 0750, config and TLS files 0600), that `/var/lib/ovms-server-x/data/` is empty or does not exist, that the databases `ovms` and `ovms_history` are empty, and that nothing holds the ports: `sudo ss -ltn | grep -E ':(6867|6868|6870|1883|8883) '` prints nothing (Mosquitto runs on `OLD_HOST`, and is stopped there at C2).
2. Install the unit if it is not there ([install.md](install.md) step 8): `sudo install -m 0644 SRC_DIR/packaging/systemd/ovms-server-x.service /etc/systemd/system/ovms-server-x.service` and `sudo systemctl daemon-reload`.
3. `sudo systemctl start ovms-server-x`, then `sudo journalctl -u ovms-server-x -n 40 --no-pager -o cat`.
4. Check the log for: `INFO server - - version 5.0...` ending in the `+site +forum +support` build, the `store` lines for the core and the history engine (both MariaDB), `INFO auth - - initial admin password written to ./data/initial-admin-password`, five `listening` lines (MP plain and TLS on 6867 and 6870, MQTT on 1883 and 8883, HTTP on 127.0.0.1:6868; no HTTPS listener, because `http.tls_listen` is empty), and no `ERROR`. A `WARN` about the file descriptor limit would read `process fd limit`; the unit sets 65536.
5. `sudo systemctl stop ovms-server-x`. The log ends with `INFO server - - stopped`.

### C8. Backup of the empty store

1. Stop-and-copy backup of [backup.md](backup.md): `sudo sh -c 'umask 077; tar -czf CUT_DIR/new-store-empty.tar.gz -C /var/lib/ovms-server-x data'`. Also `mariadb-dump --single-transaction` (the new stores are InnoDB, so this is right) of `ovms` and of `ovms_history` into `CUT_DIR` (both stores are MariaDB).
2. If an import goes wrong, restore this state, and run the import again (the imports are idempotent, but a clean state is easier to reason about).

### C9. `import-perl`, dry run (phase 1: no history)

1. Check the password file: `sudo ls -l /etc/ovms-server-x/perl-db.pass` shows mode 0600, owner `ovms-server-x`.
2. Run:

   ```sh
   sudo -u ovms-server-x ovms-server-x import-perl \
     --config /etc/ovms-server-x/ovms-server-x.toml \
     --from mysql://ovms_ro@DB_HOST:3306/SCRATCH_DB \
     --password-file /etc/ovms-server-x/perl-db.pass \
     --dry-run | tee CUT_DIR/import-perl-dry.txt
   ```

   There is **no `--history`** in phase 1 (owner decision). History is imported in phase 2 (P4).
3. Check: exit code 0, lines for `users`, `vehicles`, `tokens`, `push` and `records`. Compare with the dry run of T-3 and the dev import (dev, 18 December snapshot: users 6,201, vehicles 3,190, tokens 13,887, push 1,681, records 7,595; the production numbers will be lower after the cleanup). Read every skip reason against the table in [migrate-from-perl.md](migrate-from-perl.md).

### C10. `import-perl`

1. The same command without `--dry-run` and still without `--history`: `... | tee CUT_DIR/import-perl.txt`.
2. Check: exit code 0 (`echo $?` right after, or `PIPESTATUS`). The counts equal the dry run.
3. Run it again with `--dry-run`: `created` must be 0 on every line.

### C11. (moved to phase 2)

The forum import runs in P2, while production is live. It still must run after `import-perl` (SPEC 26.11), which phase 1 guarantees.

### C12. Apache config and an empty map

1. Install an **empty** map where Apache reads it (the real map comes in P3): `sudo install -m 0644 /dev/null /etc/httpd/ovms-forum-redirects.map`.
2. Install `CUT_DIR/apache/ovms.conf` (section 4.1) as `/etc/httpd/conf.d/ovms.conf`. The new host has no old vhosts to remove. Check that no wildcard `Listen 6868` is left anywhere: `grep -rn Listen /etc/httpd/`.
3. Install the worker limits file (T-5 item 5).
4. `sudo httpd -t` prints `Syntax OK`. If it reports `Invalid command 'RequestHeader'` or a proxy directive, a module is missing: `sudo httpd -M | grep -E 'proxy_module|proxy_http_module|headers_module|rewrite_module|ssl_module|mpm_event'`.
5. **Do not start Apache yet** (the server is not up).

### C13. Start ovms-server-x

1. `sudo systemctl start ovms-server-x`.
2. Check the journal: `sudo journalctl -u ovms-server-x -n 60 --no-pager -o cat`.
   - `INFO server - - version ...` with `+site +forum +support`.
   - `store` lines for the core and the history engine, both `mysql`.
   - `persisted vehicle records loaded: N` with N near the `records` count of the import.
   - Five `listening` lines, as in C7.
   - No `ERROR`. Read each `WARN`. Expected: none about `public_url`, none about push files, none about the `limits`. A WARN `secret file ... is readable by group or other` means a mode is wrong: fix it, then `sudo systemctl reload ovms-server-x`.
3. From the host: `curl -s http://127.0.0.1:6868/api/v2 | head -c 400; echo`. You should see JSON with `features` that include `site`, `forum` and `support`.
4. Check the push configuration loaded: no `push` WARN lines in the first minute.
5. MP and MQTT are bound on 6867, 6870, 1883 and 8883 (they bind directly). Nobody reaches them yet, because DNS still points at `OLD_HOST`.

### C14. Firewall, Apache, DNS

1. Open the missing ports (T-5 item 4) and `sudo firewall-cmd --reload`.
2. `sudo systemctl enable --now httpd`.
3. `sudo ss -ltn | grep -E ':(80|443|6867|6868|6869|6870|1883|8883) '` shows Apache on 80, 443, `PROD_IP4:6868` and `*:6869`, the server on `127.0.0.1:6868`, and the server on 6867, 6870, 1883 and 8883. If Apache says `Address already in use` on 6868, a wildcard `Listen` is left.
4. If Apache cannot connect to the server (`502`), check SELinux: `sudo ausearch -m avc -ts recent`, and the labels of T-5 item 3. Do not turn the boolean on; ask the owner.
5. Check the new host before DNS moves, with an address override: `curl -sI --resolve WWW_HOST:443:PROD_IP4 https://WWW_HOST/ | head -12` shows `200` and one `Content-Security-Policy`.
6. **Change DNS.** Point the `A` and `AAAA` records of `WWW_HOST`, `APEX_HOST` and `API_HOST` at `PROD_IP4` and `PROD_IP6`. Write the time in `CUT_DIR/cutover.log`. Check against the authoritative servers and two public resolvers: `dig +short A API_HOST @8.8.8.8`.
7. With way B of the certificate step, re-issue the certificate on the new host now (T-7, certificates, item 2).
8. Modules start to come back as their old answers expire (up to 300 s). Watch the log: `sudo journalctl -u ovms-server-x -f -o cat | grep 'session authenticated'`.

### C15. Verification

Run every check. Write the result in `CUT_DIR/cutover.log`. A failure that is not understood within the allowance is a rollback case (section 6).

**Web and API**

1. `curl -sI https://WWW_HOST/ | head -12`: `200`, one `Content-Security-Policy`, `Strict-Transport-Security`, no certificate error.
2. `curl -s https://API_HOST/api/v2 | head -c 600`: JSON from `api.get`, with `features` containing `site`, `forum` and `support`, and the host and the MP ports (`6867` and `6870`).
3. From a machine that resolves the new address: `curl -sI http://API_HOST:6868/api/v2 | head -3` and `curl -sI https://API_HOST:6869/api/v2 | head -3`: `200`, from the same server. On 6868 there is no redirect and a login there sets a cookie without `Secure`.
4. `curl -sI http://WWW_HOST/ | head -3`: `301` to `https://`. `curl -sI https://APEX_HOST/ | head -3`: `301` to `https://WWW_HOST/`.
5. WebSocket: sign in in a browser, open a vehicle, see values update, and `/api/v2/ws` shows status 101 in the network tab.
6. HTTP v1 (the Perl-compatible API): make one call as a test account, with the call and the parameters from `docs/api/http-v1.openapi.yaml`. Do not put a password on a command line that others can read. The answer must be a vehicle list, and the log must have no `ERROR`.

**Legacy MP ports**

7. 6867, plain MP, with the Perl demo client. Copy `ovms_test.pl` from the Perl repository (`v3/demos/`, the path `tools/mp-demo.sh` uses is `~/Documents/ovms/Open-Vehicle-Server/v3/demos`). In the copy change `PeerAddr` (line 25) to `API_HOST`, `PeerPort` (line 26) stays `6867`, the shared secret (line 18) to the password of a throw-away vehicle, and the vehicle id in `MP-C 0 ... TEST` (line 94). Make the throw-away vehicle first in the web UI as a test user (a new id; vehicle ids are unique). `perl ovms_test.pl` for 20 seconds. You should see `Client verification of server digest is ok` on its output, and in the server log `session authenticated` for the vehicle with `/mp-c`.
8. 6870, MP over TLS. The demo client does no TLS (no SSL code in the script). Check the certificate and the handshake: `openssl s_client -connect API_HOST:6870 -servername API_HOST </dev/null | openssl x509 -noout -issuer -dates` shows the Let's Encrypt issuer and a date of 90 days. Then a real module or app on 6870 connects (post-cutover item 1).

**MQTT**

9. 8883: `mosquitto_sub -h API_HOST -p 8883 --capath /etc/ssl/certs -t '#' -v -C 1` shows a message and no TLS error. Use a test account, not the admin. Give the login through the config file of `mosquitto_sub`, not `-P`: `read -rs MQPW`, then in a private directory (`XDG_CONFIG_HOME=$(mktemp -d)`, `umask 077`) write `-u TESTUSER` and `-P` with `"$MQPW"` to `$XDG_CONFIG_HOME/mosquitto_sub` with `printf`, and delete the directory after. Do not repeat this on 1883: an account password must not cross the cleartext port. On 1883 check only that the port answers (`nc -z API_HOST 1883`), or test it with an API key or token as the password.
10. `openssl s_client -connect API_HOST:8883 -servername API_HOST </dev/null | openssl x509 -noout -issuer -dates` shows the same certificate as 6870.

**Redirects, sitemap, robots (phase 1: no forum yet)**

11. The legacy redirects of SPEC 27.3, one curl each (`curl -sI`, expect `301` and the target): `/user/register` to `/register`, `/user/login` and `/user` to `/sign-in`, `/user/password` to `/reset`, `/user/12` to `/vehicles`, `/node` and `/rss.xml` to `/`, `/forum/active` to `/forum/latest`, `/search/node` to `/forum/search`. There is no redirect for `/support/…` (owner decision): `curl -sI https://WWW_HOST/support/old` is not a `301`; the server answers. Map-based redirects (`/node/NID`, `/comment/CID`, `/forum/TID`, files) are checked in P3.
12. `curl -s https://WWW_HOST/sitemap.xml | head -c 400` is XML with the landing pages (`/`, `/aboutus`, `/buy`, `/developers`, `/users`; only a `site` build lists them) and `/forum` (SPEC 26.14). Categories and threads come after the forum import. `curl -sI https://WWW_HOST/sitemap.xml | grep -i -E 'content-type|cache-control'` shows `application/xml` and `public, max-age=300`.
13. `curl -s https://WWW_HOST/robots.txt` is plain text with `User-agent: *` and `Disallow:` lines for `/api/`, `/support` and `/discuss/`. `curl -sI https://WWW_HOST/forum/rss.xml | head -5` answers `200` with an XML type. Apache has no `robots.txt` or `sitemap.xml` of its own.
14. `curl -sI https://API_HOST/firmware/ota/` and the same with `http://`: no redirect (SPEC 27.4). A real file from `OTA_DIR` downloads. `http://API_HOST/plugins` the same.
15. The demo car is listed and live (`[democar] enabled = true`).

**Logs**

16. `sudo journalctl -u ovms-server-x --since "-30min" -o cat | grep -E ' (WARN|ERROR) '`: read every line. Failed logins from your tests are WARN with the peer address, which must be the real address, not `127.0.0.1`.
17. `sudo tail -n 50 /var/log/httpd/error_log`: no `AH` errors.

### C16. Admin tasks

1. Read the initial password: `sudo cat /var/lib/ovms-server-x/data/initial-admin-password`. Sign in as `admin` (over https, on `https://WWW_HOST/sign-in`), set a new password (at least 10 characters).
2. Promote the owner's imported account to admin in Admin, Users, as on dev (`markwj` is admin on dev). Nobody is made admin by the import.
3. `sudo rm /var/lib/ovms-server-x/data/initial-admin-password`. Keep `/etc/ovms-server-x/perl-db.pass` until phase 2 is done (P4 removes it).
4. Back up the new store with the import done ([backup.md](backup.md)): both MariaDB databases, `data.key`, `jwt.key`. Copy it off the host, encrypted.
5. Sign in as an imported user with the old Perl or Drupal password. The `$S$` hash is replaced at the first successful login (SPEC 9.1).

### C17. Go or stay

1. The owner decides: stay on ovms-server-x, or roll back. See section 6 for the criteria.
2. If staying: send the "done" notice and start phase 2 (below). Raise the DNS TTL later (post-cutover item 10).

### Phase 2: while production is live

The importers run on the new host, as the service user, against the running server. Phase 2 starts after C17 (the owner stays). The order is fixed: P1, P2, P3, P4. P4 is independent of P2 and P3 and may run at the same time as them, or later.

Phase 2 reads the same `SCRATCH_DB` as phase 1 (already cleaned at C6). Keep it until P4 is done.

**P1. Copy the Drupal files.** On `OLD_HOST` read `DRUPAL_FILES`, on the new host write `IMPORT_DIR/files`. `sudo install -d -m 0700 -o ovms-server-x -g ovms-server-x IMPORT_DIR`, `sudo rsync -a` from `OLD_HOST` (a private route), then `sudo chown -R ovms-server-x:ovms-server-x IMPORT_DIR`. Check: `sudo du -sh IMPORT_DIR/files`. This step does not need the live importers, and can be done before the window.

**P2. Forum import (live).**

1. Check that the forum is still empty of live content: nobody has made a category or a thread. If one exists, `--live` refuses (exit 1, nothing written). Do not start P2 after users have posted.
2. Set the banner. In `/etc/ovms-server-x/ovms-server-x.toml`, section `[forum]`: `notice = "The forum is moving from the old site; it will be back shortly."`. Then `sudo systemctl reload ovms-server-x`. A forum page now shows the line (the key hot-reloads).
3. Save the server's process id where the importer can read it: `systemctl show -p MainPID --value ovms-server-x | sudo tee IMPORT_DIR/server.pid`. The server writes no pid file itself.
4. Dry run first:

   ```sh
   sudo -u ovms-server-x ovms-server-x import-drupal-forum \
     --config /etc/ovms-server-x/ovms-server-x.toml \
     --from mysql://ovms_ro@DB_HOST:3306/SCRATCH_DB \
     --password-file /etc/ovms-server-x/perl-db.pass \
     --files IMPORT_DIR/files \
     --redirects IMPORT_DIR/ovms-forum-redirects.map \
     --live --dry-run | tee CUT_DIR/import-forum-dry.txt
   ```

5. The real run, the same command without `--dry-run` and with `--pid-file`:

   ```sh
   sudo -u ovms-server-x ovms-server-x import-drupal-forum \
     --config /etc/ovms-server-x/ovms-server-x.toml \
     --from mysql://ovms_ro@DB_HOST:3306/SCRATCH_DB \
     --password-file /etc/ovms-server-x/perl-db.pass \
     --files IMPORT_DIR/files \
     --redirects IMPORT_DIR/ovms-forum-redirects.map \
     --live --pid-file IMPORT_DIR/server.pid | tee CUT_DIR/import-forum.txt
   ```

   The report ends with `reload: sent SIGHUP to PID`. If it prints `reload: no SIGHUP sent to PID; run: kill -HUP PID` (the process is not running or not permitted) or `reload: the pid file does not name a server process; run: kill -HUP <server pid>` (the pid file was unreadable, not a number, or below 2) instead, run `sudo kill -HUP $(systemctl show -p MainPID --value ovms-server-x)`. The exit code is not changed by this. `--pid-file` is refused without `--live` (exit 2).
6. Clear the banner: set `notice = ""` in `[forum]` and `sudo systemctl reload ovms-server-x`.
7. Check: exit code 0 (`PIPESTATUS`, not `tee`'s); lines for `categories`, `threads`, `posts` and `attachments`; no `author_unmapped`; `file_missing` is 0 or understood. The forum pages show the imported categories with no restart. A second run with `--live --dry-run` must report `created` 0 on every line (a real second run is allowed too: the import's own rows do not trigger the refusal). Dev on the 18 December snapshot: categories 34, threads 839 and posts 3,835 before the later changes, 104 file attachments, 0 missing, about 3,900 map lines (3,929 on 2026-12-19).

**P3. Redirect map.** Copy the map to where Apache reads it: `sudo install -m 0644 IMPORT_DIR/ovms-forum-redirects.map /etc/httpd/ovms-forum-redirects.map`. If Apache did not pick up the changed file, `sudo systemctl reload httpd`. Check: take three real lines of the map (a `/node/NID`, a `/comment/CID`, a `/forum/TID`) and one `/sites/default/files/` line: `grep -m1 '^/node/' /etc/httpd/ovms-forum-redirects.map`, and so on. `curl -sI https://WWW_HOST/node/NID | head -5` answers `301` with `Location` equal to the second field. Follow it: `curl -sIL https://WWW_HOST/node/NID | grep -E '^HTTP|^location'` ends in `200`. Repeat for the other three. Then `https://WWW_HOST/sitemap.xml` lists categories and threads, and `/forum/rss.xml` has the newest threads.

**P4. History import (live).** It writes to the `ovms_history` database only. It needs `[history] backend = "mysql"` (with `none` it is refused, exit 2), and the vehicles of phase 1 in the core store (a row for an unknown vehicle is counted `skipped_unknown_vehicle`). `--history` and `--history-only` together are refused (exit 2).

1. Dry run: 

   ```sh
   sudo -u ovms-server-x ovms-server-x import-perl \
     --config /etc/ovms-server-x/ovms-server-x.toml \
     --from mysql://ovms_ro@DB_HOST:3306/SCRATCH_DB \
     --password-file /etc/ovms-server-x/perl-db.pass \
     --history-only --dry-run | tee CUT_DIR/import-history-dry.txt
   ```

2. The real run, batched (at most 1000 rows per write, 50 ms pause by default; raise the pause with `--batch-pause-ms 200` if the MariaDB or the live traffic suffers):

   ```sh
   sudo -u ovms-server-x ovms-server-x import-perl \
     --config /etc/ovms-server-x/ovms-server-x.toml \
     --from mysql://ovms_ro@DB_HOST:3306/SCRATCH_DB \
     --password-file /etc/ovms-server-x/perl-db.pass \
     --history-only [--batch-pause-ms 50] | tee CUT_DIR/import-history.txt
   ```

   Progress goes to stderr. The run is idempotent and may be stopped and started again: a row is matched by vehicle, record type, record number and timestamp, and one already there is kept (`skipped_existing`). Perl rows are old and the live server writes the current time, so they do not collide.
3. Check: exit code 0; the `history` line shows `imported`, `skipped_expired`, `skipped_existing`, `skipped_unknown_vehicle`; read the skip list. Dev imported 1,874,588 history rows from the 18 December snapshot; the cleanup makes production lower. The rows are also bounded by `max_lifetime_days` (365). A vehicle's History tab shows old rows. A second run (`--history-only --dry-run`) creates nothing.

After P2 to P4 pass: `sudo rm /etc/ovms-server-x/perl-db.pass`, close the read-only account `ovms_ro` and the firewall opening to `DB_HOST` (section 4.2).

## 6. Rollback

`OLD_HOST` is untouched: the live database was only read (the cleanup ran on the copy), the Perl and Drupal files and the old Apache config are as they were, and Perl and Mosquitto were only stopped and disabled. A rollback restarts them and puts DNS back. Planning allowance: 20 minutes plus the DNS time (300 s TTL); measure it in the rehearsal.

### When

Roll back, before C17, if one of these holds and is not fixed within the allowance of its step:

- Modules do not log in on 6867 or 6870 (not one real module of the owner's, after 10 minutes).
- A large share of imported users cannot sign in, or the vehicle counts differ from the baseline (C0 item 2) by more than the owner accepts.
- The certificate or the proxy fails for web or `/api` clients and cannot be fixed in the window.
- The import report shows a data loss that was not in the dry run.

After C17 a rollback is possible but loses data (below). Prefer to fix forward. Once phase 2 has started, the forum on the new host holds posts that Drupal never sees.

### Steps

1. **DNS first.** Put the `A` and `AAAA` records of `WWW_HOST`, `APEX_HOST` and `API_HOST` back to `OLD_IP4` and `OLD_IP6`. Check with `dig +short A API_HOST @8.8.8.8`.
2. On `OLD_HOST`, enable and start what C2 stopped: `sudo systemctl enable --now PERL_SERVICE MQTT_SERVICE`. `sudo ss -ltn | grep -E ':(6867|6868|6869|6870|1883|8883) '` shows the Perl server on 6867 to 6870 and Mosquitto on 1883 and 8883.
3. Take Drupal out of maintenance mode (`drush --root=DRUPAL_ROOT vset maintenance_mode 0`) and put its cron line back.
4. On the new host, stop the new server and Apache so no client stays on it: `sudo systemctl disable --now ovms-server-x httpd`. The server log ends with `INFO server - - stopped`. Leave the firewall as it is, or close the ports that were new in C14.
5. Check:
   - `curl -sI https://WWW_HOST/ | head -12` shows the Drupal site (a `X-Generator: Drupal` header and no `Content-Security-Policy`). A resolver with the old TTL may show the new host for up to 300 s.
   - A module comes back on the Perl server. The Perl log shows its login.
   - A Drupal login works.
   - The count of vehicles with a `v_lastupdate` in the last hour on `LIVE_DB` rises towards the C0 baseline.
6. Keep the new store (`/var/lib/ovms-server-x/data`, databases `ovms` and `ovms_history`) for a post-mortem. Do not delete it.

The certificate (RSA, same name) is on both hosts. The Perl server and the old Apache keep the certificate they used before; check that the old certificate files are untouched. If way B of the certificate step re-issued the certificate on the new host, the old host's copy of the lineage may no longer be the newest valid one; check its end date.

### What is lost on rollback

Everything that was written to ovms-server-x after C13 stays in the new store and **is not copied back**. Perl and Drupal never see it:

- Accounts registered, passwords changed, TOTP, passkeys and API keys made on the new server. A user who changed a password there signs in with the old one again.
- Vehicles added, renamed or given a new owner, and vehicle passwords regenerated. A module given a new password on the new server must be set back to the old one.
- Push registrations, email targets and grants made on the new server.
- Forum threads, posts, tickets, attachments and moderation actions made on the new server.
- The vehicle state, history and notification history of every module that was connected to the new server. The Perl database has nothing for that period, as it has nothing for the time between C2 and the rollback.

Not lost: everything in the Perl and Drupal database at C2, because it was not changed. The cleanup of C6 was done on the copy only, so the live database still has the stale vehicles and old tokens.

If the rollback is early (before C15 ends, no user wrote anything), nothing of value is lost except the time.

## 7. After the cutover

Do these on the day, in this order. Times are from C14 (the DNS change).

1. **Devices reconnect.** Count distinct vehicles that logged in over MP: `sudo journalctl -u ovms-server-x --since "START" -o cat | grep 'session authenticated' | grep '/mp-c ' | awk '{print $5}' | sort -u | wc -l`. The fifth field is the subject (the vehicle id). Compare with the C0 baseline at +15 minutes, +1 hour, +4 hours and +24 hours. A vehicle that does not return in 24 hours is looked at by name (admin, Vehicles). Check the `WARN` lines of refused logins for one vehicle id (the module may still have an old password or the id was skipped in the import report).
2. **Apps** (MP port 6870, MQTT 8883, HTTP v1 and v2): the owner signs in with the iOS and Android apps, and a Home Assistant or MQTT client if the owner has one.
3. **Push test to the owner's devices.** In the web UI, vehicle, Notify tab, send the test message to an APNs registration and to an FCM registration. Check the log with `grep ' push '` for the delivery and the Notify tab for `last used` and no `last error`. Both must work on the production keys. If the FCM check fails, the key file or the project is wrong; the dev check of 2026-12-20 was not final for FCM.
4. **Mail.** Run the mail checklist: `plan/stage-6/mail-checklist.md` (written by the orchestrator, not in this repository). It uses the owner's mailbox only after a rehearsal with a throw-away address (SPEC 29, decision 10). Include: a password reset, an email verification, a push confirmation mail and a category-follow mail.
5. **Forum and support.** An imported forum thread opens; a new post by a signed-in user works; a ticket can be opened; `/forum/rss.xml` has the newest threads.
6. **Search engines.** Check that `https://WWW_HOST/robots.txt` and the sitemap are reachable from outside. No manual submission is required.
7. **Limits.** `grep -E ' (WARN|ERROR) '` for the first hour; look for 429 floods on the v1 limit (a legacy script that polls too fast). The v1 values are the Perl values read at T-7 (section 2.3); raise them in the config and `systemctl reload ovms-server-x` if a legitimate client is limited.
8. **Certificate renewal.** Run the deploy hook by hand: `sudo /etc/letsencrypt/renewal-hooks/deploy/ovms-server-x.sh`. The log shows `INFO config - - reloaded configuration`, and `openssl s_client` on 6870 and 8883 still shows the certificate. Check `systemctl list-timers | grep certbot`.
9. **Backups.** Schedule the backup of [backup.md](backup.md) (both MariaDB databases, `data.key`, `jwt.key`, `/etc/ovms-server-x/`, `PUSH_DIR`), copied off the host and encrypted. Restore it once on another machine.
10. **DNS.** Raise the TTLs of the three names to their normal value after 24 hours without a rollback.
11. **Security checklist.** Go through [security-checklist.md](security-checklist.md). Items that do not apply here: "`redirect_to_https = true`" (Apache does the redirect; the server must have `false`) and "close the plain listeners" (6867, 1883 stay, SPEC 27.4).
12. **Keep the old host.** `OLD_HOST` stays up, with Perl, Mosquitto and Drupal stopped and disabled, as the rollback target. Keep the Perl code and config, the Drupal root, the Drupal database export and the dump in `CUT_DIR` for at least 30 days (a recommendation), then delete the dump and the copy `SCRATCH_DB` (they hold password hashes). The Drupal export stays for admin reference (SPEC 26.11). Do not start the old Drupal again on a public address. Do not decommission `OLD_HOST` before the owner says so.
13. **Unused phone registrations.** When the server has run well for about a week, delete `push_reminder_days = 0` and `push_remove_days = 0` from the config and run `sudo systemctl reload ovms-server-x`. The defaults (reminder after 90 days, removal after 100) apply from the next hourly pass. That pass reminds all old imported registrations at once, at 600 a minute. Check the log for `unused registrations:`.
14. **Record.** Write the real timings and anything that surprised you into this page.

## 8. Things that are different from the SPEC and the other pages

This page and the SPEC are the reference. After the fixes of this change, what is left:

- SPEC 27.3 (line 125) lists "old Drupal `/support/…` to `/support`". The owner decided on 2026-12-20 that old `/support/…` links get no redirect at all. This page and [apache.md](apache.md) follow the owner. The SPEC row needs to be removed (orchestrator).
- SPEC 18 (line 1519) and section 28 decision 28 say the cleanup is done "in the Perl database before the import". The owner decided it runs on a scratch restore of the fresh dump. Same effect on the import. The SPEC wording needs a note (orchestrator).
- SPEC 27.5 says the cutover is "in the same maintenance window" for the new listen addresses; with a new host and two phases, the maintenance window is phase 1 only. The importers of phase 2 run live (section 2.6).
- `ovms-server-x.sample.toml` line 99 says `ui_path` is `"/app/"` behind Apache. SPEC 27.1 and 27.3 say `"/"`. I may not edit the sample.
- [RELEASE-NOTES.md](RELEASE-NOTES.md) lines 32 and 117 say real push is not available. It is a historical record of the release candidate and is not edited. Dev tested APNs and mail on 2026-12-20; FCM is pending.
- [rocky-dev-host.md](rocky-dev-host.md) step 5 uses `httpd_can_network_connect` on the dev host. Production does not (owner decision). The dev host config is the short test form of the production config.

## 9. Open questions for the owner

1. **Where the scratch database lives.** The cleanup script and the imports read a restore of the MySQL 8.4 dump. Options: (a) restore into the MySQL server of `OLD_HOST` as `SCRATCH_DB` and let the new host read it over TLS from one address (this page); (b) restore into a MySQL server on the new host, if one is installed. Restoring into the new host's MariaDB is not an option here: the dump comes from MySQL 8.4 and MariaDB does not read all its collations and syntax. Option (a) opens port 3306 on `OLD_HOST` for one address for the time of the imports. Option (b) needs a second database engine on the new host. Recommendation: (a), and close the port after P4.
2. **How the new host gets its RSA certificate before DNS moves.** The challenge cannot be answered on the new host while DNS points at the old one. Options: (A) a DNS challenge with the DNS provider's certbot plugin (renews by itself, needs API credentials on the host); (B) issue on `OLD_HOST` and copy the certificate, then re-issue on the new host after C14 (no DNS credentials, one more manual step, and the private key travels). Recommendation: (A) if the provider has a certbot plugin, else (B).
3. **Module trust of the certificate.** Dev's RSA chain is (YR2, Root YR, ISRG Root X1). A real module must connect to dev on 6870 before the cutover. If its firmware does not trust the chain, the cutover stops.
4. **Anything else on the old host.** The old Apache may serve more than Drupal and the OTA files (other sites, other paths on `API_HOST`). Anything not listed in section 1 is lost at the DNS change. Please name what else runs on `OLD_HOST`'s Apache and Mosquitto. Recommendation: list the old `conf.d` vhosts and `ss -ltnp` before T-5.
5. **Phase 2 timing.** The live importers exist, so phase 2 runs while production is live, as the owner decided. Remaining choice: start P2 and P4 at once after C17, or wait a day. The forum banner (`[forum] notice`) covers P2; P2 must run before users write in the forum, or `--live` refuses. Recommendation: start P2 right after C17 and P4 after the C15 checks have held for an hour.
