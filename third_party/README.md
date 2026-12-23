# Vendored rmqtt

rmqtt **0.24.0** (`retain` when the server depends on it) and rmqtt-net **0.5.0**, copied from the crates.io sources. The workspace wires them with `[patch.crates-io]` path entries so a clean checkout builds with nothing published (owner A1).

The broker’s own listener loop is not used. Our code accepts the socket and calls `rmqtt_net::Dispatcher::new` → `rmqtt::v3::process` / `rmqtt::v5::process`.

## Why this fork

Upstream 0.24 cannot produce the wire behaviour SPEC §8.2, §9.2 and §14 require. The patch is the visibility change from the stage 1 spike plus owner decisions C1–C5:

1. **Visibility.** `v3::process`, `v5::process`, `Dispatcher::new`, and the `Dispatcher` re-export are public.
2. **C1.** `AuthResult::ServerUnavailable` from `ClientAuthenticate` is CONNACK v3 `0x03` / v5 `0x88`.
3. **C2.** `AuthResult::IdentifierRejected` is CONNACK v3 `0x02` / v5 `0x85`.
4. **C3.** A server MQTT 5 DISCONNECT is written and flushed before the sink is closed. An ACL rejection with `disconnect = true` sends `0x87` (NotAuthorized). A client-id takeover sends `0x8E` (SessionTakenOver). MQTT 3 sessions are closed with no DISCONNECT.
5. **C4.** `max_session_expiry_interval` of 0 keeps no session. A non-zero cap stays `min(client, cap)`.
6. **C5.** A full session queue drops the oldest message at QoS 0, as it already did at QoS 1 and 2. Each QoS 0 drop increments `ServerContext::qos0_mqueue_drops` (`AtomicUsize`). QoS 1 and 2 drops are not included. The `messages_dropped` metric is behind the `metrics` feature and is never incremented in 0.24.0, so it is not readable on a `retain`-only build.
7. **Byte cap.** `Queue` also keeps a byte budget (`set_budget`). The weight counts the whole publish: topic, payload and MQTT 5 properties. The byte pass evicts only QoS 0. When only QoS 1 and 2 remain over the cap, the queue sets an overflow flag and the session loop disconnects the subscriber (`MessageQueueFull`, v5 `0x97`). Those disconnects increment `ServerContext::mqueue_overflow_disconnects`.
8. **CONNACK expiry.** A v5 CONNACK always carries the session-expiry cap the server assigned, including 0.

The upstream pull request is deferred (owner A3). This directory is the patch, not the PR text.

## Patch file

`rmqtt.patch` is `diff -ruN` from the pristine crates.io trees to this fork, with paths `a/…` and `b/…` so `patch -p1` applies in a directory that contains fresh `rmqtt/` and `rmqtt-net/` extractions.

Regenerate it from pristine copies (do not edit those copies):

```sh
rm -rf "$TMPDIR/rmqtt-patch" && mkdir -p "$TMPDIR/rmqtt-patch/a" "$TMPDIR/rmqtt-patch/b"
cp -a ~/.hermes/profiles/nb/cache/scratch/mqtt-eval/rmqtt "$TMPDIR/rmqtt-patch/a/rmqtt"
cp -a ~/.hermes/profiles/nb/cache/scratch/mqtt-eval/rmqtt-net "$TMPDIR/rmqtt-patch/a/rmqtt-net"
cp -a third_party/rmqtt "$TMPDIR/rmqtt-patch/b/rmqtt"
cp -a third_party/rmqtt-net "$TMPDIR/rmqtt-patch/b/rmqtt-net"
rm -rf "$TMPDIR/rmqtt-patch/b/rmqtt/tests"
(cd "$TMPDIR/rmqtt-patch" && diff -ruN a b) > third_party/rmqtt.patch
```

`third_party/rmqtt/tests/fork.rs` is left out of the patch. It is the fork’s loopback harness (`fork_*` tests), not an upstream regression suite. The dev-dependencies and `autotests = true` in `rmqtt`’s `Cargo.toml` stay in the patch so that file still builds here.

`.cargo_vcs_info.json` and `Cargo.toml.orig` are the crates.io metadata. They are unused by the build and are kept byte for byte.

`third_party/**` is `-text` in `.gitattributes` so git does not rewrite upstream line endings. Workspace clippy excludes these two crates (`.github/workflows/build.yml` does the same); their upstream style is not restyled to satisfy `-D warnings`.

Two examples that called `Listener::ws`, and two that set `cert_info`, no longer do. Those items exist only with the `ws` and `tls` features, which this fork does not enable, and `cargo test` compiles doctests with the default features. The TCP listeners in those examples are unchanged.

`deny.toml` and `.cargo/audit.toml` accept the licence and advisories that arrive only through this crate: Unlicense (`systemstat`), and the unmaintained `atomic-polyfill`, `instant`, and `chrono` advisories, plus the `heapless` 0.7 unsound ids. No upgrade exists that rmqtt 0.24.0 accepts. rmqtt and rmqtt-net declare `rust-version` 1.94.0, which is above this repository's 1.89.
