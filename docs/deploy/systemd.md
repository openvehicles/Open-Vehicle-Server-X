# systemd

The tarball has a unit file at `packaging/systemd/ovms-server-x.service`. [install.md](install.md) installs it. This page explains it.

**The unit has not been tested on a real systemd host.** The hardening below is written from the documentation. Start it and exercise a reload on a test machine before you rely on it. If the service dies with `status=31/SYS`, systemd killed it for a system call the filter does not allow. Look at `journalctl -u ovms-server-x`, then relax `SystemCallFilter` with `sudo systemctl edit ovms-server-x`. If `MemoryDenyWriteExecute=yes` is the cause, remove that line the same way.

## Install and run

```sh
sudo install -m 0644 packaging/systemd/ovms-server-x.service /etc/systemd/system/ovms-server-x.service
sudo systemctl daemon-reload
sudo systemctl enable --now ovms-server-x
```

| Command | What it does |
| :-- | :-- |
| `sudo systemctl status ovms-server-x` | Shows if it runs. |
| `sudo systemctl reload ovms-server-x` | Sends `SIGHUP`. The server re-reads the config. See [config.md](config.md). |
| `sudo systemctl restart ovms-server-x` | Stops and starts. Needed for listener, database and key changes. Connections drop. |
| `sudo systemctl stop ovms-server-x` | Sends `SIGTERM`. The log ends with `INFO server - - stopped`. |

`reload` does not tell you if the reload worked. Look at the journal. You want `reloaded configuration`. If you see `reload refused`, the old settings are still in force.

## The user: a fixed system user

The unit runs the server as `User=ovms-server-x` and `Group=ovms-server-x`. It does not use `DynamicUser`. A `DynamicUser` gets a new, unnamed user ID, so it could not read a key file that you made in `/etc`. And the server warns about any secret file that group or other can read, so loosening the mode is no way out.

So you make the user once, as root ([install.md](install.md) step 3):

```sh
sudo useradd --system --no-create-home --shell /usr/sbin/nologin ovms-server-x
```

Keep `/etc/ovms-server-x/` owned by `ovms-server-x:ovms-server-x`, with mode 0600 on the files in it: the config, the TLS chain and the key. You need no drop-in file for the user.

## What the unit says

| Line | What it does |
| :-- | :-- |
| `After=network-online.target`, `Wants=...` | Start after the network is up. |
| `User=ovms-server-x`, `Group=ovms-server-x` | The server runs as this fixed user. |
| `Type=exec` | The service counts as started when the binary has started. |
| `ExecStart=/usr/local/bin/ovms-server-x --config /etc/ovms-server-x/ovms-server-x.toml` | The binary and the config path. |
| `ExecReload=/bin/kill -HUP $MAINPID` | `systemctl reload` sends `SIGHUP`. There is no PID file. |
| `Restart=on-failure`, `RestartSec=5` | If it crashes or exits with an error, start it again after 5 seconds. A clean stop stays stopped. |
| `LimitNOFILE=65536` | The open file limit. See below. |
| `MemoryMax=4G` | The memory limit of the service. See below. |
| `StateDirectory=ovms-server-x`, `StateDirectoryMode=0750` | systemd makes `/var/lib/ovms-server-x` for it, mode 0750. |
| `WorkingDirectory=/var/lib/ovms-server-x` | Makes the default `data_dir` (`./data`) land in the state directory. |
| `ReadWritePaths=/var/lib/ovms-server-x` | The one place the server may write. |
| `ProtectSystem=strict` | The whole file system is read-only for the server, except `ReadWritePaths`. |
| `ProtectHome=yes` | `/home`, `/root` and `/run/user` are hidden. |
| `PrivateTmp=yes` | The server gets its own `/tmp`. |
| `NoNewPrivileges=yes` | The server cannot gain more rights, for example through a setuid file. |
| `RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX` | Only IPv4, IPv6 and Unix sockets. |
| `UMask=0077` | Every file the server makes is private, whatever the service manager's umask. |
| `ProtectKernelTunables=yes`, `ProtectKernelModules=yes`, `ProtectKernelLogs=yes`, `ProtectControlGroups=yes` | Kernel settings, modules, the kernel log and control groups are read-only or hidden. |
| `PrivateDevices=yes` | No access to device files. |
| `RestrictNamespaces=yes`, `RestrictRealtime=yes`, `LockPersonality=yes` | No new namespaces, no realtime scheduling, no change of the process ABI. |
| `MemoryDenyWriteExecute=yes` | No memory that is both writable and executable. The server has no JIT, so this should work. It is untested. |
| `SystemCallArchitectures=native` | Only system calls of the native architecture. |
| `SystemCallFilter=@system-service`, `SystemCallFilter=~@privileged @resources` | Allow the usual service system calls. Take away the privileged and the resource-control groups. |

The unit gives the server no extra capabilities. Every default port is above 1024, so it needs none. If you move a listener to a port below 1024, run `sudo systemctl edit ovms-server-x` and add these two lines (the unit has them as comments too; you can also uncomment them there):

```ini
CapabilityBoundingSet=CAP_NET_BIND_SERVICE
AmbientCapabilities=CAP_NET_BIND_SERVICE
```

Because of `ProtectSystem=strict`, any file the server must write has to be under `/var/lib/ovms-server-x`. This includes `mail.sink_dir` and `data_dir`. Files it only reads (config, certificates) can be anywhere that is not under `/home`.

## Environment overrides

To override a single key without editing the config, run `sudo systemctl edit ovms-server-x` and add a line, for example (the unit also has commented `Environment=` examples):

```ini
Environment=OVMS_LOG__LEVEL=debug
```

Then `sudo systemctl daemon-reload && sudo systemctl restart ovms-server-x`. A change made this way needs a restart. A reload does not re-read the unit's environment.

## Open file limit

The server logs `process fd limit N` at start. It warns if N is less than twice the sum of the four connection caps (`limits.mp_connections`, `mqtt_connections`, `http_connections`, `ws_connections`). The defaults add up to 14,500, so it wants 29,000.

The unit sets `LimitNOFILE=65536`, so with the default caps you should see no WARN. If you raise the caps a lot, twice the new sum may pass 65536. Then you see a line like this:

```
WARN server - - process fd limit 65536 is below 80000
```

Raise `LimitNOFILE` with `sudo systemctl edit ovms-server-x`, then restart.

## Memory limit

The unit sets `MemoryMax=4G` (SPEC 14 and 27, D32). The kernel kills the service when its memory passes the limit, and `Restart=on-failure` starts it again after `RestartSec`; a restart loses the live connections, so the limit exists to stop one runaway cache or connection flood from taking the whole host down, not to be reached in normal running.

The value is sized for a host at the 10k-connection target with the default caps (MP 12000, MQTT 12000, HTTP 1500, WS 3000 — about 28500 connections): count about 74 KB per connection, and add the in-process caches — the gravatar cache (at most 64 MiB) and the global WebSocket outbound cap (512 MiB). That is about 2.1 GiB for the connections plus 0.6 GiB for the caches, so 4G leaves headroom.

If you raise the connection caps, raise the limit the same way, at about 74 KB per allowed connection on top of the caches:

```sh
sudo systemctl edit ovms-server-x
```

```ini
[Service]
MemoryMax=6G
```

Then `sudo systemctl daemon-reload && sudo systemctl restart ovms-server-x`. Watch the journal (`systemctl status ovms-server-x` shows `oom-kill` in the status line when the limit was hit).

## The journal

The server writes every log line to standard output, and systemd stores it in the journal.

```sh
sudo journalctl -u ovms-server-x -f -o cat          # follow, like tail -f
sudo journalctl -u ovms-server-x --since "1 hour ago" -o cat
sudo journalctl -u ovms-server-x -o cat | grep -E " (WARN|ERROR) "  # warnings and errors
```

`-o cat` prints the server's own line without journal prefixes. See [logging.md](logging.md) for the line format.
