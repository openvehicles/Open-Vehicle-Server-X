# Security checklist

Go through this before the server is reachable from the internet. Each line says where to look.

## Accounts

- [ ] Changed the first `admin` password, and deleted `/var/lib/ovms-server-x/data/initial-admin-password` ([install.md](install.md)).
- [ ] Set `[auth] registration = "closed"` if you add every user yourself. (It is closed anyway while `mail.smtp_host` is empty.)
- [ ] Turned the demo car off if you do not want it: `[democar] enabled = false`. The sample config turns it on.
- [ ] Gave each person their own account. Turned on TOTP or a passkey for admins (Account page).

## Encryption

- [ ] A real certificate, not a self-signed one ([tls.md](tls.md)).
- [ ] Certbot's deploy hook installed and tested, so renewals reload the server.
- [ ] `[http] public_url` set to the `https://` address.
- [ ] `[http] redirect_to_https = true` (not behind a proxy that talks plain HTTP).
- [ ] `[v2] allow_password_on_plaintext = false`. The default `true` lets an account password cross plain MP.
- [ ] `[mqtt] allow_password_on_plaintext = false`. The default `true` lets an account password cross plain MQTT (1883). Keys and tokens still work there, and passwords work on TLS (8883).
- [ ] Apache logs `%U`, not `%r` ([apache.md](apache.md)), and has `ServerTokens Prod`. HSTS `includeSubDomains` only when every subdomain is HTTPS.
- [ ] Closed the plain listeners you do not need: `v2.listen = ""`, `mqtt.listen = ""`, `http.listen = ""`. Modules that cannot do TLS need 6867. HTTP v1 clients can send passwords in a query string, and on a plain HTTP listener that is readable on the wire.
- [ ] If you use MariaDB: the database is on this machine or reached over TLS (the default `ssl-mode` is required), and the password is in a `password_file`, never in the URL.

## Files

- [ ] The service runs as the fixed user `ovms-server-x` (`ps -o user= -C ovms-server-x`).
- [ ] The config, `ovms-chain.crt` and `ovms.key` in `/etc/ovms-server-x/` are mode 0600, owned by `ovms-server-x`.
- [ ] `/var/lib/ovms-server-x/data/` is mode 0700. (The server sets this at start.)
- [ ] `data.key`, `jwt.key` and the SQLite files are mode 0600. (The server sets this.)
- [ ] `[server] strict_secret_perms = true`. A loose secret file then stops the server instead of a WARN.
- [ ] Config has no secret in it. Passwords are in files named by `*_file` keys.

## Network

- [ ] The firewall allows only the ports you use ([firewall.md](firewall.md)).
- [ ] If you use a reverse proxy, the server's own HTTP listeners are on `127.0.0.1`, and `server.trusted_proxies` lists only the proxy ([reverse-proxy.md](reverse-proxy.md)).
- [ ] `limits.exempt_cidrs` is empty, or lists only addresses you control.
- [ ] fail2ban installed and tested ([logging.md](logging.md)). Optional.

## Backups and updates

- [ ] A backup of the database **and** `data.key`, copied off the machine ([backup.md](backup.md)).
- [ ] Restored from that backup at least once on another machine.
- [ ] A way to learn of new releases, and a habit of upgrading ([upgrade.md](upgrade.md)). Releases are announced on the project's releases page. Watch it, or subscribe to its releases feed.
- [ ] The operating system gets security updates.

## Watching

- [ ] Look at `journalctl -u ovms-server-x -o cat | grep -E " (WARN|ERROR) "` now and then ([systemd.md](systemd.md)).
- [ ] Know what a refused reload looks like: `ERROR config - - reload refused`.
- [ ] Push: APNs and mail push were tested live on dev on 2026-12-20. FCM is pending the owner's recheck. If you set `[push_apns]` or `[push_fcm]`, the key files are outside the deploy tree, mode 0600 in a 0700 directory, and you have sent one test message on each channel. Leave a channel's keys empty if you have not tested it.
