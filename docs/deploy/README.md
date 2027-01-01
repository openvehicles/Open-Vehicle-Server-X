# Deploying ovms-server-x

This guide is for one person running one server for a few cars. It assumes Linux with systemd. It also works for a trial on macOS, in the foreground, without systemd.

Push notifications: APNs and mail push were tested live on the dev host on 2026-12-20. FCM is not confirmed yet: the owner is rechecking it. Set up the `[push_*]` keys as in [config.md](config.md), keep the secret files outside the deploy tree, and test each channel yourself before you rely on it.

Docker is not covered yet. MariaDB and MySQL 8.4 are supported.

The APIs are described only in the YAML files in `docs/api/` of the source repository. The tarball does not ship them. This guide does not repeat them. [install.md](install.md) names the two calls you need for the first login.

## Reading order

| Page | What it covers |
| :-- | :-- |
| [install.md](install.md) | Unpack the tarball, first start, first login, first vehicle. |
| [config.md](config.md) | The sample config, section by section. What reloads, what needs a restart. |
| [tls.md](tls.md) | Your own certificate, or Let's Encrypt with certbot. |
| [reverse-proxy.md](reverse-proxy.md) | nginx or Caddy in front, real client addresses, WebSocket headers. |
| [apache.md](apache.md) | Apache httpd 2.4 in front: modules, VirtualHost, certificates, and the full openvehicles.com config (three hosts, ports 6868 and 6869, legacy redirects). |
| [rocky-dev-host.md](rocky-dev-host.md) | Build from source on a Rocky Linux 10 dev host with Apache in front, the web UI, forum and support, and a test checklist. |
| [systemd.md](systemd.md) | The service unit, reload, and the journal. |
| [firewall.md](firewall.md) | Which ports to open. The connection and rate limits. |
| [backup.md](backup.md) | Back up and restore SQLite or MariaDB, and the key files. |
| [upgrade.md](upgrade.md) | Replace the binary. Migrations. Rollback. |
| [logging.md](logging.md) | The log line, levels, redaction, fail2ban. |
| [security-checklist.md](security-checklist.md) | One page to tick through before you go live. |
| [migrate-from-perl.md](migrate-from-perl.md) | Move the data of a Perl OVMS server over with `ovms-server-x import-perl`. |
| [import-drupal-forum.md](import-drupal-forum.md) | Copy a Drupal 7 forum in with `ovms-server-x import-drupal-forum`, after `import-perl`. |
| [../user/mp-groups.md](../user/mp-groups.md) | For users: MP group messages are public to anyone who knows the group name. |
| [cutover.md](cutover.md) | Production cutover from the Perl server and Drupal: T-minus checklist, dev rehearsal, steps with checks, rollback, after-cutover checks. |
| [perl-differences.md](perl-differences.md) | What differs from the Perl server. |
| [RELEASE-NOTES.md](RELEASE-NOTES.md) | What is in this release. |

## Quick start (a trial on one machine)

The tarball is `ovms-server-x-<version>-<os>-<arch>.tar.gz`, with a `.sha256` file beside it. This runs the server in the foreground in an empty directory. For a real install on Linux, use [install.md](install.md).

1. Put the tarball and its `.sha256` file in an empty directory, and open a terminal there.
2. Check it. Linux: `sha256sum -c ovms-server-x-*.tar.gz.sha256`. macOS: `shasum -a 256 -c ovms-server-x-*.tar.gz.sha256`. You should see `...tar.gz: OK`.
3. Unpack it. The archive has no top folder, so make one: `mkdir ovms && tar -xzf ovms-server-x-*.tar.gz -C ovms && cd ovms`
4. Copy the sample config: `cp ovms-server-x.sample.toml ovms-server-x.toml`
5. Make a self-signed certificate: `mkdir -p config && openssl req -x509 -newkey rsa:2048 -nodes -days 365 -keyout config/ovms.key -out config/ovms-chain.crt -config <(printf '[req]\ndistinguished_name=dn\nprompt=no\nx509_extensions=v3\n[dn]\nCN=localhost\n[v3]\nsubjectAltName=DNS:localhost,IP:127.0.0.1\nbasicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth\n') && chmod 600 config/ovms.key` (use bash or zsh).
6. Start it: `./ovms-server-x`. It reads `./ovms-server-x.toml`. You should see `INFO auth - - initial admin password written to ./data/initial-admin-password` and six `listening` lines.
7. In a second terminal, read the password: `cat data/initial-admin-password`
8. Open `http://localhost:6868/` and sign in as `admin` with that password.
9. The server makes you set a new password. Do it.
10. Delete the password file: `rm data/initial-admin-password`

The trial uses the sample config as it is. It listens on all interfaces on ports 6867, 6868, 6869, 6870, 1883 and 8883. If one of them is busy, the server cannot open it. To change a port, or to keep a listener local, edit its key in `ovms-server-x.toml`: `v2.listen`, `v2.tls_listen`, `mqtt.listen`, `mqtt.tls_listen`, `http.listen`, `http.tls_listen`. For example `listen = "127.0.0.1:6868"` binds to this machine only, and `""` closes the listener. Plain HTTP on `0.0.0.0` sends passwords in the clear, so for a trial on a shared network bind `http.listen`, `v2.listen` and `mqtt.listen` to `127.0.0.1`. See [config.md](config.md). The sample turns on the demo car (`DEMO`), so you will see a moving car at once. Registration stays closed until you set up mail (see [config.md](config.md)).
