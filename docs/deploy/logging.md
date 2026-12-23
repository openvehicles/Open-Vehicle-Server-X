# Logging and fail2ban

## Where the log goes

The server writes every line to standard output, one event per line. Under systemd that is the journal ([systemd.md](systemd.md)). On a trial run it is your terminal.

## The line

```text
<YYYY-MM-DDTHH:MM:SS.mmmZ> <LEVEL> <component> <conn> <subject> <message>
```

A real example from a start-up:

```text
2026-12-15T10:47:34.803Z INFO server - - version 5.0.20261215-6865129-dirty
```

| Field | What it holds |
| :-- | :-- |
| time | UTC, with milliseconds. |
| `LEVEL` | `ERROR`, `WARN`, `INFO`, `DEBUG` or `TRACE`. |
| `component` | `server`, `config`, `core`, `store`, `history`, `auth`, `v2`, `mqtt`, `http`, `ws`, `push`, `mail` or `democar`. |
| `conn` | `#<id>@<address:port>/<proto>` for a connection, for example `#412@203.0.113.9:51122/mp-c`. `<proto>` is `mp-c`, `mp-a-0`, `mp-a-1`, `mp-b`, `mp-ws`, `mqtt`, `mqtts`, `mqtt-ws`, `mqtt-wss`, `http` or `ws`. A dash (`-`) when there is no connection. |
| `subject` | The vehicle (`DEMO`), a user (`u:alice`), both (`DEMO/u:alice`), or `-`. A name that has been claimed but not yet proven ends in `?` (`DEMO?`). A failed MP login is tied to the vehicle name that was tried this way. A failed web login (HTTP v1, HTTP v2, WebSocket) has `-`: the server never writes the user name of a failed web login into the log. |
| `message` | The text. Cut at 1,024 characters. |

Text that came from the other side of a connection is escaped (control characters show as `\xNN`) and cut short, so nobody can forge a log line.

Set `[log] format = "json"` to get the same fields as JSON members instead (`time`, `level`, `component`, `conn`, `peer`, `proto`, `subject`, `message`).

### What each level means

| Level | Meaning |
| :-- | :-- |
| `ERROR` | Given up, or you need to act. |
| `WARN` | Something failed and recovered: a refused login, a protocol error, a connection that was replaced. |
| `INFO` | Start-up, listeners, reloads, the initial admin password file, MP sessions starting and ending, commands, the demo car and its owner created, a user deleted, push accepted, and a login refused because the account is disabled. |
| `DEBUG` | Routine detail: connections accepted, message summaries, HTTP paths. |
| `TRACE` | Decoded protocol frames. |

## Levels per part, vehicle or user

In the config:

```toml
[log]
level = "info"

[log.component]
v2 = "debug"

[log.vehicle."DEMO"]
level = "debug"

[log.user."alice"]
level = "debug"
```

The most specific setting wins: vehicle, then user, then component, then `log.level`. This lets you watch one misbehaving car at `debug` while everything else stays quiet. Change the file and run `sudo systemctl reload ovms-server-x`. No restart is needed.

## What is never logged

Passwords, tokens, API keys (including the token in a WebSocket `session.hello`), the `Authorization` and `Cookie` headers, digests and session keys, TOTP codes, vehicle passwords, the secret part of a command, and URL query strings.

The first admin password goes to a file, not to the log.

The server writes no INFO line for a web login, a password change, or the creation of the `admin` account. The only trace of the `admin` account is `auth - - initial admin password written to <path>`. A successful MP login logs `session authenticated`. To see web activity, use `DEBUG` (it logs HTTP paths).

## fail2ban

fail2ban can ban an address that fails to sign in again and again. Every failed sign-in is one `WARN` line with the address in it. The line has no user name for a web sign-in (the subject is `-`). It has the vehicle name and `?` for MP. For example (this one is written out by hand from the format, an MP one):

```text
2026-12-15T10:47:34.803Z WARN v2 #412@203.0.113.9:51122/mp-c DEMO? authentication failed
```

The tarball has an example filter and an example jail. They match the bare `authentication failed` line on the `v2` (MP), `mqtt`, `http` and `ws` components. So failed web sign-ins (HTTP v1, HTTP v2 and the WebSocket) are matched too. Near-miss lines, such as `disabled`, `replayed client token`, `plaintext password refused` and `rate_limited`, are not matched.

**These files have not been tested against a real fail2ban.** The regular expressions were written from the log format only. Test them (steps 3 and 4) before you rely on them.

1. Install them:

   ```sh
   sudo cp packaging/fail2ban/filter.d/ovms-server-x.conf /etc/fail2ban/filter.d/
   sudo cp packaging/fail2ban/jail.d/ovms-server-x.conf /etc/fail2ban/jail.d/
   ```

2. Read `/etc/fail2ban/jail.d/ovms-server-x.conf`. It reads the journal (`backend = systemd`, `journalmatch = _SYSTEMD_UNIT=ovms-server-x.service`). It bans after 10 failures in 10 minutes, for one hour. The `port` line lists the default ports. Change it if you moved a listener.

3. Test the filter against your own log:

   ```sh
   journalctl -u ovms-server-x -o cat --no-pager > /tmp/ovms.log
   fail2ban-regex /tmp/ovms.log /etc/fail2ban/filter.d/ovms-server-x.conf
   ```

   To get a failure to test with, connect a module, an MQTT client or a web login once with a wrong password. You should see `Lines: ... matched` and a non-zero match count for the failregex. If the count is zero, the filter does not fit your log. Do not turn it on.

4. Run the local self-check. It needs only `python3` (standard library) and no fail2ban. Run it from the root of the unpacked tarball:

   ```sh
   python3 packaging/fail2ban/check-filter.py
   ```

   It reads the failregex lines from the filter file and checks them against sample lines in `packaging/fail2ban/samples/`: every line in `match.log` must match, and none in `nomatch.log`. It stands in for `fail2ban-regex`; only a real `fail2ban-regex` run is authoritative.

5. Start the jail and look at it:

   ```sh
   sudo systemctl reload fail2ban
   sudo fail2ban-client status ovms-server-x
   ```

Two limits:

- Behind a proxy that connects from `127.0.0.1`, a ban does not stop the proxied traffic (see [reverse-proxy.md](reverse-proxy.md)).
- The server also slows repeated failures by itself, without fail2ban. See the limits in [firewall.md](firewall.md). fail2ban is an extra layer, not a requirement.
