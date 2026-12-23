# ovms-server-x

`SPEC.md` wins on behaviour and implementation. `DEFINITIONS.md` defines words only; it never overrides what `SPEC.md` says the server does. Use its terms in conversation, docs, UI copy, and new code. If a file disagrees with `SPEC.md` on behaviour, follow `SPEC.md` and fix the file.

## How to work

- Stages and their order are `SPEC.md` section 19. Briefs are in `~/Documents/Hermes-OVMS/plan/stage-N/`.
- Machine-readable API contracts live in `docs/api/` (`SPEC.md` section 17). Where a contract and `SPEC.md` disagree, correct the contract.
- Confirm wire behavior against the local reference trees before inventing it. Legacy facts with file:line references are in `~/Documents/Hermes-OVMS/plan/research/D-compat-inventory.md`.
- After any code change that affects the running server or UI, rebuild before claiming it is done. The SPA under `web/` is embedded into the binary via `ovms-http` (`rust-embed` of `web/dist`); editing `web/` alone does nothing until `cargo build -p ovms-server-x` (or the workspace build) reruns `crates/ovms-http/build.rs`. Tell the user to restart the process if they are already running `target/debug/ovms-server-x`.
- Reference trees, when present:
  - `~/Documents/ovms/Open-Vehicle-Server` (Perl server, compatibility oracle)
  - `~/Documents/ovms/Open-Vehicle-Monitoring-System-3` (module firmware)
  - `~/Documents/ovms/Open-Vehicle-Android` and `Open-Vehicle-iOS` (raw v2 apps)
  - `~/Documents/ovms/OVMS-X` (pluggable client; current live path is `platforms/ovmsv2api.ts`)

## Shape of the code

- Rust, Tokio, Axum, rustls. One `ovms-server-x` binary.
- Adapters do not call each other. MP, MQTT, HTTP v1, and HTTP v2 call the core. The core speaks metrics, commands, and events.
- Legacy RC4, Base64, and HMAC-MD5 stay inside `ovms-v2`. Password hashes are Argon2id. JWT signing is EdDSA.
- Live metrics stay in the in-memory LiveStore, which is also the MQTT retained store. Do not write them to `CoreStore` or `HistoryStore`.
- The build must keep working on macOS, Windows, and Linux. No Unix-only path in the default binary. Reload is `SIGHUP` on Unix and `server.reload` on every platform (`SPEC.md` section 12). There is no PID file.
- `ovms-server-x --version` prints `5.0.<YYYYMMDD>-<git describe>` (`SPEC.md` section 18).

## Indentation

Whitesmiths style, two spaces, for all code in this repository. See [Whitesmiths Style](https://activeclickweb.com/whitesmiths/index.html). The opening brace is indented to the block, the closing brace lines up with it, and the body is at that same indent.

```rust
fn serve(ready: bool)
  {
  if ready
    {
    run();
    }
  }
```

Do not run default `rustfmt` or Prettier over these files. Their usual brace layout is not Whitesmiths.

## Compatibility

- Ports, unless config overrides them: MP `6867`, TLS MP `6870`, HTTP `6868`, HTTPS `6869`, MQTT `1883` and `8883`. Both plaintext and TLS listeners are defaults. `GET /apiv2` is served on both MP ports (`SPEC.md` section 5). MQTT over WebSocket is `GET /mqtt` on the HTTP ports.
- Leave `/api/...` and `/api/v1/...` behavior alone. New resources go to `/api/v2`.
- Android and iOS use `MP-A 0`. OVMS-X uses `MP-A 1` on `/apiv2`. Support both. Vehicle-facing MQTT stays usable at MQTT 3.1.1. The MQTT listeners also speak 3.1 and 5.

## Tests

- A change is done when its check passes, not when the code compiles.
- Protocol tests use fixtures captured from the reference server or module. Do not hand-wave a codec.
- `cargo test --workspace` stays green. Add the test in the crate that owns the behavior.
