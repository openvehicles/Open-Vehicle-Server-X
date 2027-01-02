# The config file

The server reads one TOML file. The file has no secrets in it. A secret is always the path of another file.

The file you start from is `ovms-server-x.sample.toml` in the tarball. It lists every key and its default, with a comment for each. Nothing loads the sample itself. Copy it and edit the copy.

- The path is given with `--config <path>`. The default is `./ovms-server-x.toml`. The systemd unit passes `--config /etc/ovms-server-x/ovms-server-x.toml`.
- A key you leave out gets its built-in default. A key the server does not know is an error, and the server will not start.
- An environment variable `OVMS_<SECTION>__<KEY>` overrides one key, for example `OVMS_LOG__LEVEL=debug`. It works only for single keys. Lists and nested tables (`[[auth.oidc]]`, `[log.component]`, `[log.vehicle."<id>"]`, `[log.user."<name>"]`) are file-only.
- Relative paths in the file are relative to the server's working directory. Under the unit that is `/var/lib/ovms-server-x`. Use absolute paths for certificates and secrets.

## Features of the build

The server has three Cargo features, all off by default: `site` (the home page `/` and the landing pages `/aboutus`, `/users`, `/developers`, `/buy`, `/certificates` and `/privacypolicy`), `forum` and `support`. A feature that is built is on; there is no config key that switches it. The openvehicles.com build is `cargo build --release --locked --features ovms-server-x/site,ovms-server-x/forum,ovms-server-x/support`, or `FEATURES=site,forum,support tools/package.sh`. A build without `site` has no landing pages: `/`, `/home` and unknown paths go to `/forum` (a build with `forum`) or to My OVMS, and `/sitemap.xml` lists no landing page. `ovms-server-x --version` and `GET /api/v2` (`features`) show what was built (SPEC sections 15.1, 18 and 26.1).

## Reload or restart

Send `SIGHUP` (`sudo systemctl reload ovms-server-x`). The server re-reads the whole file.

- Everything applies at once, except the keys in the next list.
- **These need a restart.** A reload that changes any of them is refused. The server logs an `ERROR config ... reload refused: <keys>` line and keeps the old settings:
  - every listen address (`v2.listen`, `v2.tls_listen`, `mqtt.listen`, `mqtt.tls_listen`, `http.listen`, `http.tls_listen`);
  - `core_db.backend`, `core_db.url`, `history.backend`, `history.url`;
  - `server.data_dir`;
  - `auth.jwt_key_file`, `auth.data_key_file`;
  - `core_db.password_file`, `history.password_file`.
- `mail.password_file` and `mail.sink_dir` are read once at start. A changed path is ignored on reload.
- A file with an error is refused as a whole. The old settings stay.
- Existing connections are never dropped by a reload.

After a reload, look for `INFO config - - reloaded configuration` in the log.

## Section by section

### `[server]`

| Key | Default | What to do |
| :-- | :-- | :-- |
| `data_dir` | `./data` | Leave it. Under the unit it is `/var/lib/ovms-server-x/data`. Needs a restart. |
| `public_name` | `OVMS Server` | Set a name you like. It shows in the web UI, emails and passkey prompts. |
| `trusted_proxies` | `[]` | Leave empty unless you use a reverse proxy. See [reverse-proxy.md](reverse-proxy.md). |
| `strict_secret_perms` | `false` | Set `true` once your key files are mode 0600. Then a loose file stops the server instead of giving a WARN. |

The server makes `data_dir` mode 0700 at start.

### `[v2]`

The MP listeners (the protocol the car modules use).

| Key | Default | What to do |
| :-- | :-- | :-- |
| `listen` | `0.0.0.0:6867` | Plain MP. Set `""` to close it if no module needs it. |
| `tls_listen` | `0.0.0.0:6870` | MP over TLS. |
| `allow_password_on_plaintext` | `true` | Set `false` so account passwords are refused on plain MP. Vehicle passwords still work. |

### `[mqtt]`

| Key | Default | What to do |
| :-- | :-- | :-- |
| `listen` | `0.0.0.0:1883` | Plain MQTT. Set `""` to close it. |
| `tls_listen` | `0.0.0.0:8883` | MQTT over TLS. |
| `message_expiry_interval` | `2592000` | Leave it. |
| `allow_password_on_plaintext` | `true` | Set `false` so an account password is refused on plain MQTT (1883 and plain WebSocket). An API key or token still works there, and any password works on TLS. Reloads without a restart. |

### `[http]`

One address serves the web UI, HTTP v1, HTTP v2, `/api/v2/ws` and `/mqtt`.

| Key | Default | What to do |
| :-- | :-- | :-- |
| `listen` | `0.0.0.0:6868` | Plain HTTP. |
| `tls_listen` | `0.0.0.0:6869` | HTTPS. |
| `public_url` | `""` | **Set it** to the address people use, for example `https://ovms.example.org`. Without it, password reset, email verification, OIDC and passkeys are off, and registration closes while email verification is required. Set it behind a proxy too (see [reverse-proxy.md](reverse-proxy.md)). Reloads. |
| `redirect_to_https` | `false` | Set `true` to send plain HTTP to HTTPS. Do not set it behind a proxy that talks plain HTTP to the server. Reloads. |
| `cors_origins` | `[]` | Leave empty. `"*"` is refused. Reloads. |
| `v1_session_seconds` | `300` | Leave it. Reloads. |
| `map_tile_url` | `https://tile.openstreetmap.org/{z}/{x}/{y}.png` | Raster tile URL for the map on the vehicle Status tab. An empty string turns the map off. The tile server's origin is added to the `img-src` of the Content-Security-Policy. OpenStreetMap's public tile server is for low volume and expects a valid `User-Agent` or `Referer`; with many users, run or rent your own tile server. Reloads. |
| `map_attribution` | `© OpenStreetMap contributors` | Attribution text. The web UI shows it collapsed behind a small (i) control that opens on click. Keep it correct for your tile provider. Reloads. |
| `catalogue_url` | `https://catalogue.openvehicles.com/catalogue.json` | The list of vehicle pictures. The browser of each user loads the list and the pictures from that site, so its origin is added to `img-src` and `connect-src` of the Content-Security-Policy. An empty string turns the pictures off; the choices of the owners stay stored. To use your own copy, host the OVMS-X-catalogue repository on a site that sends `Access-Control-Allow-Origin`. Reloads. |

### `[tls]`

| Key | Default | What to do |
| :-- | :-- | :-- |
| `chain_file` | `config/ovms-chain.crt` | Your certificate, then the CA chain. |
| `key_file` | `config/ovms.key` | The private key. Mode 0600. |

All three TLS listeners use this one pair. If any `tls_listen` is non-empty and a file is missing or bad, the server does not start. To run with no TLS at all, set all three `tls_listen` to `""`. A reload re-reads the files for new connections. See [tls.md](tls.md).

### `[core_db]`

The accounts and vehicles.

| Key | Default | What to do |
| :-- | :-- | :-- |
| `backend` | `sqlite` | `sqlite` is right for a few cars. `mysql` means MariaDB 10.6 or newer, or MySQL 8.0 or newer. |
| `url` | `""` | Empty means `<data_dir>/ovms.db`. For MariaDB: `mysql://USER@HOST/ovms`, with no password in the URL. |
| `password_file` | `""` | For MariaDB, the path of a file that holds the password. |

MariaDB connections use TLS by default. For a database on the same machine with no TLS, add `ssl-mode=disabled` to the URL.

### `[history]`

| Key | Default | What to do |
| :-- | :-- | :-- |
| `backend` | `none` | The built-in default, when the key is absent, is `none`: it keeps no history. The sample config sets `sqlite` (file `<data_dir>/history.db`, as Perl kept history), so a first install has a History tab, utilisation and the message log. Set `mysql` for a server database. |
| `url`, `password_file` | `""` | As for `[core_db]`. |
| `log_records_seconds` | `86400` | How long the message log is kept: every record a module sends is also written as a history row, so the Android 12 V battery screen has data (`C32,D`). The location record `L` is not logged; the server keeps no location history (SPEC §33.6). `0` turns it off. It only works when `backend` is not `none`. It is high volume while a car drives. `max_rows_per_vehicle` still caps it. Reloads. |
| `queue_records` | `8192` | How many unacknowledged `H` records the write queue holds. A full queue drops the record and counts it in `records_dropped`. Startup only: a reload that changes it is refused. |
| `drain_seconds` | `30` | How long the history writer drains its queue at shutdown. What is left is counted and logged as lost. Startup only: a reload that changes it is refused. |

### `[auth]`

| Key | Default | What to do |
| :-- | :-- | :-- |
| `registration` | `open` | Set `closed` if you add all users yourself. It is closed anyway while mail is not set up. Reloads. |
| `email_verification` | `required` | Leave it, or `optional` or `off`. Reloads. |
| `jwt_key_file` | `""` | Empty means `<data_dir>/jwt.key`. The server makes it at first start. Back it up. |
| `data_key_file` | `""` | Empty means `<data_dir>/data.key`. The server makes it at first start. **Back it up with the database.** See [backup.md](backup.md). |
| `[[auth.oidc]]` | none | Optional single sign-on. Needs `public_url`. File-only. Reloads. |

The two key files must be different files.

### `[mail]`

Mail is for registration, email checks, password reset and the confirmation of email notification addresses (a new address gets no notification until its owner uses the link). If you add every user yourself, you can leave it empty.

| Key | Default | What to do |
| :-- | :-- | :-- |
| `from` | `""` | The sender, for example `OVMS <ovms@example.org>`. |
| `transport` | `smtp` | `sink` writes each mail to a file in `sink_dir` and sends nothing. For tests only. |
| `smtp_host` | `""` | Your SMTP server. While empty, registration is closed and the log says so. |
| `smtp_port` | `587` | 587 for `starttls`, 465 for `tls`, 25 for `none`. |
| `smtp_tls` | `starttls` | `starttls`, `tls` or `none`. |
| `username` | `""` | Empty sends with no login. |
| `password_file` | `""` | Path of a file that holds the SMTP password. Read once at start. |
| `sink_dir` | `""` | Empty means `<data_dir>/mail-sink`. |

### Push sections

`[push_apns]`, `[push_fcm]` and `[push_remote]` are for push notifications. APNs was tested live on dev on 2026-12-20. FCM is pending the owner's recheck. With the defaults (no key files) the log says `APNS is off` and `FCM is off`. Keep the secret files outside the deploy tree, mode 0600 in a 0700 directory. `push_remote.hub_url` does nothing (the server logs a WARN that it is ignored).

### `[limits]`

Leave all of it unless you know why you are changing it. The defaults are in the sample, with the names of the keys. The main ones are in [firewall.md](firewall.md). `vehicles_per_user` is `0`, which means no limit; set a number to limit each user. `module_summaries_per_vehicle` is `5` (1 to 100): the newest stored module summaries kept per vehicle (SPEC section 8.6). All `[limits]` keys reload. At start the server logs `process fd limit N`. If N is below the number it expects, it logs a WARN. See [systemd.md](systemd.md).

### `[log]`

| Key | Default | What to do |
| :-- | :-- | :-- |
| `level` | `info` | `error`, `warn`, `info`, `debug` or `trace`. |
| `format` | `text` | `text` or `json`. |
| `[log.component]`, `[log.vehicle."<id>"]`, `[log.user."<name>"]` | none | Extra levels for one part, vehicle or user. See [logging.md](logging.md). |

All of `[log]` reloads.

### `[democar]`

| Key | Default | What to do |
| :-- | :-- | :-- |
| `enabled` | `false` (the sample says `true`) | `true` runs the fake car `DEMO`. |
| `owner` | `demo` | The user that owns `DEMO`. It is made with login off. Pick a name nobody uses. |
| `public` | `false` | `true` lets every signed-in user see `DEMO`. They cannot command it. |
| `commands_per_minute` | `300` | Commands a minute that `DEMO` takes from all app users together, at least 1. |

Reloads.

### `[metrics]`

| Key | Default | What to do |
| :-- | :-- | :-- |
| `forget_after` | `604800` | Seconds a car may be offline before its metrics are deleted (7 days). The last record of each type is not deleted: it stays, marked old, until the vehicle is deleted. Reloads. |
| `persist_interval_seconds` | `10` | How often the last record of each type is written to the core database. A crash loses at most this much. Reloads. |

### `[mcp]`

The MCP endpoint, `POST /api/v2/mcp`, for AI clients. The section is optional. It uses the HTTP listeners above. The guide for users is [../user/mcp.md](../user/mcp.md).

| Key | Default | What to do |
| :-- | :-- | :-- |
| `enabled` | `true` | Set `false` to switch the endpoint off. It then answers `404`. Reloads. |
| `raw_console` | `false` | `true` adds the tool `run_console_command`, which sends any console command, unlock included, for a key with the `command` permission. Leave it `false` unless you want that. It limits the MCP endpoint only. A key with `command` can still send any command through the ordinary API. Reloads. |
| `command_wait_seconds` | `5` | How long an MCP action, or the raw console, waits for the module's answer before it returns the command as still open. The wait ends at the earlier of this time after the command is submitted and `limits.handler_timeout_seconds` minus 2 after the request starts (10 s by default, so 8 s). A handler timeout of 0 leaves only this setting. Reloads. |

The endpoint takes an API key only, with the `read` permission. The action tools need `command` as well. The key reaches every vehicle of its owner. A client that supports only OAuth cannot connect. The size and time limits are those of `[limits]`. The server answers `404` for `/.well-known/oauth-protected-resource`, `/.well-known/oauth-authorization-server` and `/.well-known/openid-configuration`.

### `[notify]`

| Key | Default | What to do |
| :-- | :-- | :-- |
| `vece_dir` | `""` | Empty uses the built-in error-code texts (the Perl `vece/*.vece` files). Give a directory of `*.vece` files to add or replace texts. |

## What the server checks at start

- The config must parse. Unknown keys, a bad listen address or a bad CIDR stop the start with `error:` on stderr (or `ERROR config` in the log).
- `http.cors_origins` must not contain `"*"`.
- `http.public_url` must start with `http://` or `https://` and name a host.
- Every secret file you name must exist, or the server does not start. The two exceptions are the JWT and data keys, which the server makes if they are missing. `tls.key_file` is checked only while a TLS listener is set.
- A secret file that group or other can read gives a WARN. With `strict_secret_perms = true` it stops the server. The certificate chain is public and is not checked.
