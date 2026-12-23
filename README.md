# ovms-server-x

`ovms-server-x` is a Rust server for the Open Vehicle Monitoring System. It replaces the Perl server and speaks MP v2, MQTT v3 and the HTTP and WebSocket APIs. `SPEC.md` is the specification, and `docs/deploy/` has the operator guides.

Behaviour of the rewrite is specified in `SPEC.md`. The commented config reference is [`ovms-server-x.sample.toml`](ovms-server-x.sample.toml). Nothing loads that file. The notes below describe the binary currently in this tree.

Run commands from the repository root so the default config path resolves.

## API documentation

The five machine-readable contracts live in `docs/api/` (MP, MQTT, HTTP v1, HTTP v2, WebSocket v2; `SPEC.md` section 17). From the repository root:

```sh
scripts/api-docs.sh all
```

This lints all five contracts, then writes HTML to `target/api-docs/index.html`. It needs `node` and `npx`; the tool versions are pinned in the script. `scripts/api-docs.sh lint` and `scripts/api-docs.sh html` run each half alone.

Two helpers sit in `tools/`: `tools/dev-cert.sh` makes the development certificates (see below), and `tools/metric-labels.py` generates the web UI's metric labels from the firmware documentation.

## Build

```sh
cargo build --release
```

The release binary is `target/release/ovms-server-x` (`target/release/ovms-server-x.exe` on Windows). A debug build is `cargo build`, which writes `target/debug/ovms-server-x`.

## Test

```sh
cargo test --workspace
```

## Run

Copy the sample, make development certificates, and start the binary. From the repository root:

```sh
cp ovms-server-x.sample.toml ovms-server-x.toml
bash tools/dev-cert.sh
cargo build --release -p ovms-server-x
./target/release/ovms-server-x
```

`--config` defaults to `./ovms-server-x.toml`. `tools/dev-cert.sh` writes `config/ovms-chain.crt` and `config/ovms.key`, which are the `[tls]` `chain_file` and `key_file` defaults, plus `config/ovms-ca.crt`, `config/ovms-ca.key`, and `config/ovms.crt`. `config/` is git-ignored. Clients that check the handshake trust `config/ovms-ca.crt`.

The first start creates `./data` (`server.data_dir`, mode 0700 on Unix) and, when the user table is empty, an `admin` account with `must_change_password`. The password is written once to `./data/initial-admin-password` (mode 0600 on Unix). The log line is the path (`initial admin password written to ...`), not the password.

With the sample's listen addresses left as they are, the process opens:

| Address | What |
| :-- | :-- |
| `0.0.0.0:6867` | MP, and `GET /apiv2` (`v2.listen`) |
| `0.0.0.0:6870` | MP over TLS, and `GET /apiv2` (`v2.tls_listen`) |
| `0.0.0.0:1883` | MQTT 3.1, 3.1.1, and 5 (`mqtt.listen`) |
| `0.0.0.0:8883` | MQTT over TLS (`mqtt.tls_listen`) |
| `0.0.0.0:6868` | HTTP: HTTP v1, HTTP v2, the web UI, `/api/v2/ws`, and MQTT over WebSocket at `GET /mqtt` (`http.listen`) |
| `0.0.0.0:6869` | HTTPS, with the same paths including `GET /mqtt` (`http.tls_listen`) |

An empty listen string does not open that listener. Environment variables override single-level keys: `OVMS_<SECTION>__<KEY>`. For the MQTT listeners that is `OVMS_MQTT__LISTEN` and `OVMS_MQTT__TLS_LISTEN`.

On macOS and Linux, `SIGHUP` reloads the config file. A reload that would change a listener address is refused. A missing config file, or a missing TLS certificate when a TLS listener is set, prints an `error:` line to stderr and exits non-zero.

## Command line

| Parameter | Meaning |
| :-- | :-- |
| `--config <path>` | TOML config file. Default: `./ovms-server-x.toml`, relative to the working directory. |
| `--version` | Print the version, then exit 0. |
| `--help`, `-h` | Print command help, then exit 0. |

```sh
./target/release/ovms-server-x --version
./target/release/ovms-server-x --config ovms-server-x.toml
./target/release/ovms-server-x --config /etc/ovms/ovms-server-x.toml
```

## Configuration

The commented reference for the accepted specification is [`ovms-server-x.sample.toml`](ovms-server-x.sample.toml). Nothing loads it. Copy it to `config/ovms-server-x.toml` or `./ovms-server-x.toml` when running the server described in `SPEC.md` section 12.

`--config` defaults to `./ovms-server-x.toml`. Paths inside a config file, such as the database file and the TLS certificate, are used as written and are not resolved against the config file's directory.

Environment variables override the file. The name is `OVMS_<TABLE>__<KEY>` with a double underscore between the table and the key:

```sh
OVMS_MQTT__LISTEN=127.0.0.1:1883 ./target/release/ovms-server-x
```

| Variable | Config key |
| :-- | :-- |
| `OVMS_V2__LISTEN` | `v2.listen` |
| `OVMS_V2__TLS_LISTEN` | `v2.tls_listen` |
| `OVMS_HTTP__LISTEN` | `http.listen` |
| `OVMS_HTTP__TLS_LISTEN` | `http.tls_listen` |
| `OVMS_MQTT__LISTEN` | `mqtt.listen` |
| `OVMS_MQTT__TLS_LISTEN` | `mqtt.tls_listen` |
| `OVMS_MQTT__URL` | `mqtt.url` |
| `OVMS_TLS__KEY` | `tls.key` |
| `OVMS_TLS__CRT` | `tls.crt` |
| `OVMS_CORE_DB__BACKEND` | `core_db.backend` |
| `OVMS_CORE_DB__PATH` | `core_db.path` |
| `OVMS_CORE_DB__URL` | `core_db.url` |
| `OVMS_HISTORY__BACKEND` | `history.backend` |
| `OVMS_HISTORY__PATH` | `history.path` |
| `OVMS_HISTORY__URL` | `history.url` |
| `OVMS_AUDIT__BACKEND` | `audit.backend` |
| `OVMS_AUTH__ISSUER` | `auth.issuer` |
| `OVMS_CACHE__BACKEND` | `cache.backend` |

There is no `profile` key. Each engine is chosen on its own. Unknown keys and unknown engine names are rejected.

| Setting | Allowed values | Value used when the key is omitted |
| :-- | :-- | :-- |
| `core_db.backend` | `sqlite`, `postgres`, `mysql` | `sqlite` |
| `history.backend` | `none`, `sqlite`, `mysql`, `postgres`, `timescale` | `none` |
| `mqtt.backend` | `embedded`, `external` | `embedded` |
| `audit.backend` | `core_db`, `memory` | `core_db` |
| `auth.issuer` | `embedded`, `external` | `embedded` |
| `cache.backend` | `memory`, `redis` | `memory` |

An omitted `core_db.url` is `sqlite:./data/ovms.db`. An omitted `history` backend stores nothing. The listen addresses and the first-start admin password file are in the Run section. TLS defaults are `config/ovms-chain.crt` and `config/ovms.key`.
