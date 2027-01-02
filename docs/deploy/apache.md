# Behind Apache httpd 2.4

A small install does not need a proxy: the server speaks TLS itself. Use Apache if you already run it on this host and want one front door on port 443 for the web UI and the HTTP APIs. **openvehicles.com does need Apache** (SPEC 27, 27.5). It is the front for three host names and for the old ports 6868 and 6869, and it serves the OTA files. That layout is in [openvehicles.com: three hosts and the old ports](#openvehiclescom-three-hosts-and-the-old-ports) below. For nginx or Caddy, see [reverse-proxy.md](reverse-proxy.md).

This page assumes Apache and `ovms-server-x` run on the same Linux host, installed as in [install.md](install.md). The first part is the simple case: one host name, one site. Commands are for Debian and Ubuntu. The openvehicles.com layout follows it, and notes for RHEL-family systems come last.

## What goes through Apache

Apache handles only HTTP: the web UI, HTTP v1 (`/api/...` and `/api/v1/...`, the Perl-compatible API), HTTP v2 (`/api/v2/...`), and the WebSockets `/api/v2/ws` and `/mqtt`. They all share one server port, 6868. v1 needs no special Apache rule.

Car modules, apps and MQTT clients use raw TCP. They do not go through Apache. They connect straight to the server:

| Port | What | Through Apache? |
| :-- | :-- | :-- |
| 443 | Web UI, HTTP APIs, WebSockets | Yes. Apache ends TLS here. |
| 6870 | MP over TLS | No. The server's own copy of the certificate. |
| 6867 | MP, plain | No. |
| 8883 | MQTT over TLS | No. The server's own copy of the certificate. |
| 1883 | MQTT, plain | No. |
| 6868 | The server's plain HTTP, bound to `127.0.0.1` | Apache talks to it. The server's own listener is never public. On openvehicles.com Apache also answers on the public 6868 and 6869 for old clients (SPEC 27.5; see below). |

```
browser ──TLS 443──> Apache ──http──> 127.0.0.1:6868 ──> ovms-server-x
module / app ──TLS 6870 / 8883 (direct)──────────────> ovms-server-x
```

## Before you start

1. Pick a host name, for example `ovms.example.org`. Make an `A` record (and an `AAAA` record if the host has public IPv6) that points at this host. Modules and apps use the same name for ports 6870 and 8883, so the certificate must be for it.
2. Open the firewall ports:

   | Port | Open? |
   | :-- | :-- |
   | 80 | Yes. Redirect, and certbot. |
   | 443 | Yes. |
   | 6870 | Yes. MP over TLS. |
   | 8883 | Yes. MQTT over TLS. |
   | 6867 | Only for modules that cannot do TLS. |
   | 1883 | Only if you want plain MQTT. |
   | 6868, 6869 | Closed in this simple setup. Open them only if old clients use those ports. They are then Apache's, never the server's. On openvehicles.com they stay open, served by Apache (SPEC 27.5; see the openvehicles.com section). |

   ```sh
   sudo ufw allow 80/tcp
   sudo ufw allow 443/tcp
   sudo ufw allow 6870/tcp
   sudo ufw allow 8883/tcp
   ```

   See [firewall.md](firewall.md) for the rest.
3. Install the server as in [install.md](install.md), up to but not including the first start. Skip its certificate step: this page does it.

## Apache modules

You need Apache 2.4.47 or newer for `upgrade=websocket`. Check with `apache2ctl -v` (or `httpd -v`). Debian 12 and Ubuntu 22.04 are new enough.

```sh
sudo apt install apache2
sudo a2enmod proxy proxy_http ssl headers rewrite
sudo systemctl restart apache2
```

- With `upgrade=websocket` you do not need `mod_proxy_wstunnel`. This page does not cover Apache older than 2.4.47, which needs it.
- `rewrite` is used by the port 80 site below, for the redirect.
- The server sends no Server-Sent Events. Nothing in the web UI needs response buffering turned off.

## Certificates

Two programs need the same certificate: Apache (port 443), and `ovms-server-x` (ports 6870 and 8883).

Apache reads the certbot files as root. The server does not run as root, and `privkey.pem` is readable by root only, so the server cannot read it in `/etc/letsencrypt/`. The fix is a deploy hook that copies the certificate into `/etc/ovms-server-x/`, owned by the service user, and reloads the server.

1. Install certbot:

   ```sh
   sudo apt install certbot
   ```

2. Make a port 80 site first, so certbot can answer its challenge. Do not enable the 443 site yet: Apache will not start while its certificate files are missing.

   ```sh
   sudo mkdir -p /var/www/certbot
   sudo tee /etc/apache2/sites-available/ovms-http.conf >/dev/null <<'EOF'
   <VirtualHost *:80>
     ServerName ovms.example.org

     Alias /.well-known/acme-challenge/ /var/www/certbot/.well-known/acme-challenge/
     <Directory /var/www/certbot/.well-known/acme-challenge/>
       Require all granted
     </Directory>

     RewriteEngine On
     RewriteCond %{REQUEST_URI} !^/\.well-known/acme-challenge/
     RewriteRule ^ https://%{SERVER_NAME}%{REQUEST_URI} [R=301,L]
   </VirtualHost>
   EOF
   sudo a2ensite ovms-http
   sudo apachectl configtest && sudo systemctl reload apache2
   ```

3. Get the certificate:

   ```sh
   sudo certbot certonly --webroot -w /var/www/certbot -d ovms.example.org \
     --key-type rsa --rsa-key-size 2048
   ```

   The key is RSA because modules on 6870 and 8883 need it (SPEC 27.2).

   You should see `Successfully received certificate`. The files are in `/etc/letsencrypt/live/ovms.example.org/`. (`certbot --apache` also works, but it edits your site files. The webroot form leaves them alone.)

4. Make the deploy hook. certbot runs it after every issue and renewal:

   ```sh
   sudo tee /etc/letsencrypt/renewal-hooks/deploy/ovms-server-x.sh >/dev/null <<'EOF'
   #!/bin/sh
   set -e
   live=/etc/letsencrypt/live/ovms.example.org
   install -m 0600 -o ovms-server-x -g ovms-server-x "$live/fullchain.pem" /etc/ovms-server-x/ovms-chain.crt
   install -m 0600 -o ovms-server-x -g ovms-server-x "$live/privkey.pem" /etc/ovms-server-x/ovms.key
   systemctl reload ovms-server-x || true
   systemctl reload apache2
   EOF
   sudo chmod 0755 /etc/letsencrypt/renewal-hooks/deploy/ovms-server-x.sh
   sudo /etc/letsencrypt/renewal-hooks/deploy/ovms-server-x.sh
   ```

   The files are copied first. `|| true` lets Apache reload when the server is not running yet (before its first start). Use `httpd` instead of `apache2` on systems that call the unit that.

5. Check the renewal timer. A dry run does not call deploy hooks:

   ```sh
   sudo certbot renew --dry-run
   systemctl list-timers | grep certbot
   ```

   You should see `Congratulations, all simulated renewals succeeded` and a certbot timer. Let's Encrypt certificates last 90 days. certbot renews them about 30 days before they end.

### How the server picks up a renewal

`SIGHUP` (`systemctl reload ovms-server-x`) makes the server re-read the config and the two `[tls]` files. New TLS handshakes on 6870 and 8883 then use the new certificate. Open connections are not dropped. The server does not watch the files by itself, so without the reload it keeps the old certificate until a restart. The hook does the reload. See [tls.md](tls.md).

The server needs the two files for as long as `v2.tls_listen` or `mqtt.tls_listen` is set, even if you close `http.tls_listen`.

## Server config

Edit `/etc/ovms-server-x/ovms-server-x.toml`:

```toml
[server]
trusted_proxies = ["127.0.0.1/32", "::1/128"]

[http]
listen = "127.0.0.1:6868"
tls_listen = ""
public_url = "https://ovms.example.org"
redirect_to_https = false

[tls]
chain_file = "/etc/ovms-server-x/ovms-chain.crt"
key_file = "/etc/ovms-server-x/ovms.key"
```

Leave the `v2` and `mqtt` listen keys at their defaults. Set `v2.listen` or `mqtt.listen` to `""` if you do not want the plain ports.

- `server.trusted_proxies`: list only the proxy. The server then reads `X-Forwarded-For` and `X-Forwarded-Proto` from it, and from nobody else. Entries are addresses or CIDRs. Apache may connect over IPv4 or IPv6 loopback, so list both.
- `http.listen = "127.0.0.1:6868"`: only Apache, on this host, can reach the plain port.
- `http.tls_listen = ""`: closes 6869. Use `"127.0.0.1:6869"` if you want a direct HTTPS port for yourself on the machine.
- `http.public_url`: the public address, with no port when you use 443. The server also needs it for password-reset links, email verification, OIDC and passkeys.
- `http.redirect_to_https = false`: Apache talks plain HTTP to the server. `true` would redirect every request, forever.
- `tls.chain_file` and `tls.key_file`: the copies made by the deploy hook. Do not point them at `/etc/letsencrypt/live/...`: the service user cannot read the key there.

Changing a listen address needs a restart: `sudo systemctl restart ovms-server-x`. A reload refuses it. `public_url`, `trusted_proxies` and the TLS files reload.

### The Origin rule

The server checks the browser's `Origin` header on `/api/v2/ws` and on state-changing requests made with the session cookie. A request passes when `Origin` is missing, equals the origin of `http.public_url`, or equals the request's own scheme and `Host` (host names compare without regard to case). Any other origin gets `403`.

`ProxyPreserveHost On` keeps the browser's `Host` header, so a page on `https://ovms.example.org` matches `public_url`. A browser on 443 sends no port in `Origin`, so `public_url` must have none either. If you serve on another port, put it in both.

### Cookie `Secure` flag and security headers

Apache talks plain HTTP to the server, so the server cannot see TLS on its own. It marks the session cookie `Secure` and sends `Strict-Transport-Security` when `http.public_url` starts with `https://`, or when a trusted proxy sent `X-Forwarded-Proto: https`. The config above does both.

The server already sends its own `Content-Security-Policy` and the other security headers. Do not add them in Apache, or each one arrives twice.

## The VirtualHost

Put the 443 site in `/etc/apache2/sites-available/ovms.conf`. Replace `ovms.example.org`. The port 80 site from the certificate steps already redirects. Keep it.

```apache
<VirtualHost *:443>
  ServerName ovms.example.org

  SSLEngine on
  SSLCertificateFile    /etc/letsencrypt/live/ovms.example.org/fullchain.pem
  SSLCertificateKeyFile /etc/letsencrypt/live/ovms.example.org/privkey.pem

  ProxyPreserveHost On
  ProxyAddHeaders   On
  ProxyTimeout      3600

  RequestHeader set X-Forwarded-Proto "https"

  # WebSockets first. The more specific paths must come before "/".
  ProxyPass /api/v2/ws http://127.0.0.1:6868/api/v2/ws upgrade=websocket
  ProxyPass /mqtt      http://127.0.0.1:6868/mqtt      upgrade=websocket

  ProxyPass        / http://127.0.0.1:6868/
  ProxyPassReverse / http://127.0.0.1:6868/
</VirtualHost>
```

Why each line matters:

| Line | Why |
| :-- | :-- |
| `ProxyPreserveHost On` | The server sees the public `Host`, not `127.0.0.1:6868`. The Origin check needs it. |
| `ProxyAddHeaders On` | The default. Apache appends the client address to `X-Forwarded-For`. The server reads the list from the right and takes the first address that is not a trusted proxy, so a header the client sends itself is ignored. |
| `ProxyTimeout 3600` | The default is the `Timeout` value, often 60 s. An idle WebSocket would be cut. The server pings every 20 s (`limits.ws_ping_seconds`) and closes a connection that sends nothing for 60 s (`limits.ws_idle_seconds`). |
| `RequestHeader set X-Forwarded-Proto "https"` | Tells the server the browser used HTTPS. It counts only from a trusted proxy. |
| `upgrade=websocket` | Passes the WebSocket upgrade. |

**Body size.** When a request's `Content-Length` is over the server's cap, the server answers `413` at once and closes the connection without reading the body (`[limits] http_body_bytes`, 64 KiB by default). Behind Apache that does not reach the browser as `413`: Apache is still sending the body, sees the connection close, and answers `502 Bad Gateway`. To keep the `413`, set `LimitRequestBody` in Apache to the server's cap for each route, so that Apache refuses the body itself and never contacts the server:

```apache
  LimitRequestBody 65536

  <Location /files>
    LimitRequestBody 10551296
  </Location>
```

`65536` is `http_body_bytes`. `10551296` is `attachment_max_bytes` (10485760) plus 64 KiB of multipart framing, as in the openvehicles.com config below. Change both when you change the keys. A route with a larger cap needs a larger `LimitRequestBody` of its own, or Apache refuses a request the server would take: `POST /api/v2/push/deliver` takes 1 MiB (`push_hub_body_bytes`), and the no-JavaScript support forms (`/support/new` and ticket replies, after sign-in) take up to 5 attachments of `attachment_max_bytes` each plus 64 KiB.

Enable it, then start the server:

```sh
sudo a2ensite ovms
sudo apachectl configtest
sudo systemctl reload apache2
sudo systemctl enable --now ovms-server-x
```

`configtest` should print `Syntax OK`. The first login is in [install.md](install.md). Use `https://ovms.example.org/` instead of port 6869.

## Access log and headers

HTTP v1 clients may send the password in the query string. Apache must not write it to the log. The server cannot control Apache's log. Log the path (`%U`), not the request line (`%r`), which includes the query string:

```apache
LogFormat "%h %l %u %t \"%m %U %H\" %>s %b \"%{Referer}i\" \"%{User-Agent}i\"" ovms
CustomLog "logs/ovms_access.log" ovms
```

Use this format in every VirtualHost of the config, including 80, 6868 and 6869. Check an old log too: if it was written with `%r` or the `combined` format, it may hold passwords and tokens. Rotate it out and delete it, or strip the query strings.

Hide the Apache version, in the main config (once, outside the VirtualHosts):

```apache
ServerTokens Prod
ServerSignature Off
```

The server sends `Strict-Transport-Security` without `includeSubDomains`. Do not add `includeSubDomains` in Apache until every subdomain of your domain is served over HTTPS. For openvehicles.com this is a check the owner makes before the cutover. A subdomain that only answers on plain HTTP is unreachable for browsers once the header is cached, and HSTS is hard to undo.

## Real client addresses and fail2ban

With `server.trusted_proxies` set to the loopback addresses, the server logs and limits the real browser address, not `127.0.0.1`. The login limits and per-address caps then work per client.

Without it, the server sees every web request as coming from Apache. The log shows `127.0.0.1`, one client's failed logins slow everyone's, and fail2ban would try to ban `127.0.0.1`. Always set `trusted_proxies`.

fail2ban ([logging.md](logging.md)) then bans the real address. Add `443` to the `port` line of `/etc/fail2ban/jail.d/ovms-server-x.conf`, so a banned address cannot reach Apache. MP and MQTT are direct, so the log already has the real address for them. The filter has not been tested against a real fail2ban.

## Check it

1. `sudo apachectl configtest` shows `Syntax OK`.
2. The redirect and the headers:

   ```sh
   curl -sI http://ovms.example.org/ | head -3
   curl -sI https://ovms.example.org/ | head -12
   ```

   The first shows `301` to `https://`. The second shows `200`, one `Content-Security-Policy` line, and no certificate error.
3. Port 6868 is closed from outside. From another machine, `curl -m 5 http://ovms.example.org:6868/` should time out or be refused.
4. Open `https://ovms.example.org/` and sign in. In the browser tools, the session cookie `ovms_session` shows `Secure` and `HttpOnly`.
5. Open a vehicle (or the demo car). Values update live, and no "connection lost" banner shows. In the network tab, `/api/v2/ws` shows status `101`.
6. A login line in the server log shows your real address, not `127.0.0.1`:

   ```sh
   sudo journalctl -u ovms-server-x -n 20 --no-pager -o cat
   ```

7. A module: set its server to `ovms.example.org`, port 6870, with TLS. The vehicle comes online, and the log shows the module's address.
8. MQTT over TLS on 8883. Use your own credentials:

   Do not put the password on the command line: `ps` and the shell history would show it. Read it into a variable and hand it over in a private config file. `mosquitto_sub` reads `$XDG_CONFIG_HOME/mosquitto_sub`:

   ```sh
   read -rs -p 'MQTT password: ' MQPW; echo
   export XDG_CONFIG_HOME="$(mktemp -d)"
   ( umask 077; printf -- '-u %s\n-P %s\n' '<user>' "$MQPW" > "$XDG_CONFIG_HOME/mosquitto_sub" )
   mosquitto_sub -h ovms.example.org -p 8883 --capath /etc/ssl/certs -t '#' -v -C 1
   rm -rf "$XDG_CONFIG_HOME"; unset MQPW XDG_CONFIG_HOME
   ```

   You should see a message and no TLS error.
9. Both ports should show the Let's Encrypt certificate and its end date:

   ```sh
   openssl s_client -connect ovms.example.org:6870 -servername ovms.example.org </dev/null | openssl x509 -noout -issuer -dates
   openssl s_client -connect ovms.example.org:8883 -servername ovms.example.org </dev/null | openssl x509 -noout -issuer -dates
   ```

10. Logs: `sudo journalctl -u ovms-server-x -f` for the server, and `/var/log/apache2/error.log` for Apache.

## Troubleshooting

| Symptom | Cause and fix |
| :-- | :-- |
| WebSocket closes at once with `403`, "connection lost" banner | The `Origin` matches neither `http.public_url` nor the `Host` the server received. Check `ProxyPreserveHost On`, and that `public_url` has the same scheme, host and port as the browser's address (no `:443`). Then `sudo systemctl reload ovms-server-x`. |
| WebSocket drops after a minute of quiet | `ProxyTimeout` too low, or another proxy in front of Apache. |
| `502 Bad Gateway` | The server is down, or `http.listen` is not `127.0.0.1:6868`. Check `systemctl status ovms-server-x` and `ss -ltn \| grep 6868`. |
| Every web request logs `127.0.0.1` | `server.trusted_proxies` is empty or does not list the address Apache connects from. |
| Redirect loop | `redirect_to_https = true` while Apache talks plain HTTP. |
| `/api/v2/ws` answers with a page, not `101` | The `ProxyPass /` line is above the WebSocket lines, or Apache is older than 2.4.47. |
| Apache will not start: `SSLCertificateFile ... does not exist` | The 443 site was enabled before certbot ran. Run `sudo a2dissite ovms`, get the certificate, enable it again. |
| Modules or `mosquitto_sub` say the certificate expired, weeks after setup, while the web UI is fine | The server still serves its old copy. The deploy hook is missing or not executable, or `systemctl reload ovms-server-x` failed. Run the hook by hand, then check with the `openssl s_client` lines above. |
| `WARN config ... tls.key_file ... is readable by group or other` | The copy is not mode 0600. The hook uses `install -m 0600`. |
| The server will not start, `ERROR config` names the TLS files | The hook has not run yet, or the paths in `[tls]` are wrong. |

## openvehicles.com: three hosts and the old ports

This is the production layout of SPEC 27.2 to 27.5. It is the only full copy of the Apache config. [cutover.md](cutover.md) uses it and does not repeat it. The simple case above is not changed by this section.

What it does:

- One Apache 2.4 (event MPM) with one certificate (RSA) for `WWW_HOST`, `APEX_HOST` and `API_HOST`.
- `WWW_HOST` (www.openvehicles.com): everything goes to ovms-server-x, which serves the web UI at `ui_path = "/"` (SPEC 27.1, 27.2). There is no static document root and no `/app/`. The old Drupal paths are redirected first (SPEC 27.3).
- `API_HOST` (api.openvehicles.com): `/firmware/` and `/plugins/` are static files (SPEC 27.4). Everything else goes to ovms-server-x, WebSockets included.
- `APEX_HOST` (openvehicles.com): `301` to `https://WWW_HOST`.
- Ports 6868 (plain) and 6869 (HTTPS) stay open for old clients, served by Apache, with the rules of `API_HOST` on 443 (SPEC 27.5).
- Port 80 redirects to HTTPS on every host, except `/firmware/` and `/plugins/` on `API_HOST` and the ACME challenge path (SPEC 27.2). Port 80 and 443 for `/firmware/` have no redirect, because modules may not follow one (SPEC 27.4).
- ovms-server-x listens on `127.0.0.1:6868` only, has no HTTPS listener, and trusts the loopback proxy (SPEC 27.5):

  ```toml
  [server]
  trusted_proxies = ["127.0.0.1/32", "::1/128"]

  [http]
  listen = "127.0.0.1:6868"
  tls_listen = ""
  public_url = "https://www.openvehicles.com"
  redirect_to_https = false
  ui_path = "/"
  ```

Names to replace in the config below:

| Name | Meaning |
| :-- | :-- |
| `WWW_HOST`, `APEX_HOST`, `API_HOST` | `www.openvehicles.com`, `openvehicles.com`, `api.openvehicles.com`. The port 80 rewrite rule also has `api\.openvehicles\.com` written out. |
| `PROD_IP4`, `PROD_IP6` | The public addresses. `Listen` for 6868 must name them (SPEC 27.5). |
| `ACME_WEBROOT` | A directory Apache serves under `/.well-known/acme-challenge/`. |
| `OTA_DIR` | The directory that holds `firmware/` and `plugins/`. |

Rules of the config:

- `Listen` for 6868 names the addresses. A wildcard (`Listen 6868` or `0.0.0.0:6868`) covers loopback and clashes with ovms-server-x on `127.0.0.1:6868`. Ports 80, 443 and 6869 may use wildcards (SPEC 27.5).
- Port 6868 does not redirect, because old clients may not follow a redirect. It sends `X-Forwarded-Proto: http`, so no `Secure` cookie is set on it (SPEC 27.5).
- `ProxyPass` wins over `RewriteRule` when both match a path, so the legacy paths are exempted with `ProxyPassMatch ... !` first. Check that your Apache build does the same.
- There is **no redirect for `/support/…`** (owner decision, 2026-12-20). Old Drupal support links go to ovms-server-x like any other path, and `/support/new` and `/support/t/…` stay routes of the new UI (SPEC 26.3). SPEC 27.3 still lists "old Drupal `/support/…` to `/support`"; the owner's decision replaces that row.
- `ProxyTimeout` is above 60 s, because the server pings every 20 s (SPEC 27.2).
- `LimitRequestBody 10551296` on `/files` is `attachment_max_bytes` (10485760) plus 64 KiB of multipart framing (SPEC 27.2). Change both if you change the key.
- Apache's `MaxRequestWorkers` and `ServerLimit` must cover the HTTP and WebSocket caps of SPEC 14 (1500 and 1000). [rocky-dev-host.md](rocky-dev-host.md) step 5.4 has values: `ServerLimit 100`, `ThreadsPerChild 25`, `MaxRequestWorkers 2500`. Check them with `tools/loadgen` through Apache before the cutover (SPEC 27.2).
- The server sends its own security headers. Apache adds none.
- Apache has no `robots.txt` or `sitemap.xml` of its own. The server serves them and the forum feeds, so Apache forwards them (SPEC 27.3).
- The map file comes from `import-drupal-forum --redirects` ([import-drupal-forum.md](import-drupal-forum.md)). Its lines are `/node/11 /forum/t/ID/slug`.
- Port 6868 and 6869 forward everything, as `API_HOST` does on 443. The block has no `/firmware/` exception on them: the firmware fetches OTA files on 80 and 443 (SPEC 27.4). If an old module fetches OTA files from 6868, add the two `ProxyPass ... !` lines and the `Alias` lines to those two sites.
- The `ProxyPassMatch` lines and the last three `RewriteRule` lines of the `WWW_HOST` site (keys that are not in the map) are not in the SPEC. They send an unknown key to the nearest listing instead of an Apache 404.
- The `txt:` map has no quoting: Apache splits each line on whitespace into `key value`. The forum import therefore writes every path percent-encoded (a space, a control character or a non-ASCII byte as `%XX`), so each line stays two fields (SPEC 26.11, 31 L19). Do not edit a line by hand to add a space.

```apache
# CUT_DIR/apache/ovms.conf (copy to /etc/httpd/conf.d/ovms.conf at C12)
Listen 80
Listen 443
Listen PROD_IP4:6868
Listen [PROD_IP6]:6868
Listen 6869 https

ProxyTimeout 3600
RewriteMap ovmsmap txt:/etc/httpd/ovms-forum-redirects.map

# ---- 80: redirect, except ACME and OTA ----
<VirtualHost *:80>
  ServerName WWW_HOST
  ServerAlias APEX_HOST API_HOST
  Alias /.well-known/acme-challenge/ ACME_WEBROOT/.well-known/acme-challenge/
  <Directory ACME_WEBROOT/.well-known/acme-challenge/>
    Require all granted
  </Directory>
  # /firmware/ and /plugins/ on API_HOST stay plain, no redirect
  Alias /firmware/ OTA_DIR/firmware/
  Alias /plugins/  OTA_DIR/plugins/
  <Directory OTA_DIR>
    Options Indexes
    Require all granted
  </Directory>
  RewriteEngine On
  RewriteCond %{REQUEST_URI} !^/\.well-known/acme-challenge/
  RewriteCond %{HTTP_HOST} !^api\.openvehicles\.com$ [NC,OR]
  RewriteCond %{REQUEST_URI} !^/(firmware|plugins)/
  RewriteRule ^ https://%{HTTP_HOST}%{REQUEST_URI} [R=301,L]
</VirtualHost>

# ---- 443: APEX_HOST goes to WWW_HOST ----
<VirtualHost *:443>
  ServerName APEX_HOST
  SSLEngine on
  SSLCertificateFile    /etc/letsencrypt/live/WWW_HOST/fullchain.pem
  SSLCertificateKeyFile /etc/letsencrypt/live/WWW_HOST/privkey.pem
  RewriteEngine On
  RewriteRule ^ https://WWW_HOST%{REQUEST_URI} [R=301,L]
</VirtualHost>

# ---- 443: WWW_HOST, everything to ovms-server-x ----
<VirtualHost *:443>
  ServerName WWW_HOST
  SSLEngine on
  SSLCertificateFile    /etc/letsencrypt/live/WWW_HOST/fullchain.pem
  SSLCertificateKeyFile /etc/letsencrypt/live/WWW_HOST/privkey.pem

  ProxyPreserveHost On
  ProxyAddHeaders   On
  RequestHeader set X-Forwarded-Proto "https"

  # The server's [limits] http_body_bytes cap, so Apache answers 413 itself
  # and the browser never sees the close as 502 (see "Body size" above).
  LimitRequestBody 65536

  <Location /files>
    LimitRequestBody 10551296
  </Location>

  # Old Drupal paths are answered by Apache (SPEC 27.3). These are not proxied.
  ProxyPassMatch ^/(user|node|comment)(/|$) !
  ProxyPassMatch ^/(rss\.xml|search/node)(/|$) !
  ProxyPassMatch ^/forum/(active|[0-9]+)/?$ !
  ProxyPassMatch ^/sites/default/files/ !
  ProxyPassMatch ^/(ce|cert|certs|certificate|certification|certifications|fcc|rohs|news|newpartitions)/?$ !

  RewriteEngine On
  RewriteRule ^/user/register/?$ /register [R=301,L]
  RewriteRule ^/user(/login)?/?$ /sign-in [R=301,L]
  RewriteRule ^/user/password/?$ /reset [R=301,L]
  RewriteRule ^/user/.+ /vehicles [R=301,L]
  RewriteRule ^/(node|rss\.xml)/?$ / [R=301,L]
  RewriteRule ^/(ce|cert|certs|certificate|certification|certifications|fcc|rohs)/?$ /certificates [R=301,L]
  RewriteRule ^/news/?$ / [R=301,L]
  RewriteRule ^/newpartitions/?$ /forum/t/782/partitioning-scheme [R=301,L]
  RewriteRule ^/forum/active/?$ /forum/latest [R=301,L]
  RewriteRule ^/search/node(/.*)?$ /forum/search [R=301,QSD,L]
  # The map of import-drupal-forum: /node/NID, /comment/CID, /forum/TID, files
  RewriteCond ${ovmsmap:%{REQUEST_URI}|NONE} !=NONE
  RewriteRule ^ ${ovmsmap:%{REQUEST_URI}} [R=301,L]
  # A key that is not in the map ends at the nearest listing
  RewriteRule ^/(node|comment)/ / [R=301,L]
  RewriteRule ^/forum/[0-9]+/?$ /forum [R=301,L]
  RewriteRule ^/sites/default/files/ / [R=301,L]

  ProxyPass /api/v2/ws http://127.0.0.1:6868/api/v2/ws upgrade=websocket
  ProxyPass /mqtt      http://127.0.0.1:6868/mqtt      upgrade=websocket
  ProxyPass /          http://127.0.0.1:6868/
  ProxyPassReverse /   http://127.0.0.1:6868/
</VirtualHost>

# ---- 443: API_HOST ----
<VirtualHost *:443>
  ServerName API_HOST
  SSLEngine on
  SSLCertificateFile    /etc/letsencrypt/live/WWW_HOST/fullchain.pem
  SSLCertificateKeyFile /etc/letsencrypt/live/WWW_HOST/privkey.pem
  ProxyPreserveHost On
  ProxyAddHeaders   On
  RequestHeader set X-Forwarded-Proto "https"
  Alias /firmware/ OTA_DIR/firmware/
  Alias /plugins/  OTA_DIR/plugins/
  <Directory OTA_DIR>
    Options Indexes
    Require all granted
  </Directory>
  ProxyPass /firmware/ !
  ProxyPass /plugins/  !
  ProxyPass /api/v2/ws http://127.0.0.1:6868/api/v2/ws upgrade=websocket
  ProxyPass /mqtt      http://127.0.0.1:6868/mqtt      upgrade=websocket
  ProxyPass /          http://127.0.0.1:6868/
  ProxyPassReverse /   http://127.0.0.1:6868/
</VirtualHost>

# ---- 6869: old HTTPS port, same rules as API_HOST on 443 ----
<VirtualHost *:6869>
  ServerName API_HOST
  SSLEngine on
  SSLCertificateFile    /etc/letsencrypt/live/WWW_HOST/fullchain.pem
  SSLCertificateKeyFile /etc/letsencrypt/live/WWW_HOST/privkey.pem
  ProxyPreserveHost On
  ProxyAddHeaders   On
  RequestHeader set X-Forwarded-Proto "https"
  ProxyPass /api/v2/ws http://127.0.0.1:6868/api/v2/ws upgrade=websocket
  ProxyPass /mqtt      http://127.0.0.1:6868/mqtt      upgrade=websocket
  ProxyPass /          http://127.0.0.1:6868/
  ProxyPassReverse /   http://127.0.0.1:6868/
</VirtualHost>

# ---- 6868: old plain port. No redirect, no Secure cookie ----
<VirtualHost PROD_IP4:6868 [PROD_IP6]:6868>
  ServerName API_HOST
  ProxyPreserveHost On
  ProxyAddHeaders   On
  RequestHeader set X-Forwarded-Proto "http"
  ProxyPass /api/v2/ws http://127.0.0.1:6868/api/v2/ws upgrade=websocket
  ProxyPass /mqtt      http://127.0.0.1:6868/mqtt      upgrade=websocket
  ProxyPass /          http://127.0.0.1:6868/
  ProxyPassReverse /   http://127.0.0.1:6868/
</VirtualHost>
```

The legacy redirects of SPEC 27.3 that this config implements (the `/support` row of the SPEC is dropped by the owner):

| Old path | New |
| :-- | :-- |
| `/user/register` | `/register` |
| `/user/login`, `/user` | `/sign-in` |
| `/user/password` | `/reset` |
| other `/user/…` | `/vehicles` |
| `/node/<nid>`, `/comment/<cid>`, `/forum/<tid>`, `/sites/default/files/…` | from the map of the forum import (SPEC 26.11) |
| `/node`, `/rss.xml` | `/` |
| `/forum/active` | `/forum/latest` |
| `/search/node` | `/forum/search` |

Check: `sudo apachectl configtest` (or `httpd -t`) prints `Syntax OK`. Then run the checks of [cutover.md](cutover.md) section 5, step C15, with real map lines. The certificate, the deploy hook and the SELinux and firewall settings of this host are in [cutover.md](cutover.md) (T-7 and T-5).

## RHEL, Rocky, Alma, Fedora

- Packages: `sudo dnf install httpd mod_ssl`. The unit is `httpd`. Use `httpd -t` and `systemctl reload httpd`, also in the deploy hook.
- There is no `a2enmod`. `mod_proxy`, `mod_proxy_http`, `mod_headers`, `mod_ssl` and `mod_rewrite` load from `/etc/httpd/conf.modules.d/` and are on by default.
- There is no `sites-available`. Put the VirtualHosts in `/etc/httpd/conf.d/ovms.conf`. Write the port 80 one first, get the certificate, then add the 443 one.
- SELinux stops Apache from listening on, and connecting to, a non-standard port. Give 6868 and 6869 the `http_port_t` type (`sudo semanage port -a -t http_port_t -p tcp 6868`, the same for 6869; `-m` if the port has a type already). That is the production rule: leave `httpd_can_network_connect` off ([cutover.md](cutover.md) T-5 item 3, owner decision). A proxy to a local port that has no `http_port_t` label needs `sudo setsebool -P httpd_can_network_connect 1`; the dev host uses it ([rocky-dev-host.md](rocky-dev-host.md) step 5).
- Firewall: `sudo firewall-cmd --permanent --add-service=http --add-service=https --add-port=6870/tcp --add-port=8883/tcp && sudo firewall-cmd --reload`.
- certbot comes from EPEL or snap.

## Limits of this setup

- The server does not watch the certificate files. It reloads them on `SIGHUP` only, so the deploy hook is required.
- The server cannot read `/etc/letsencrypt/live/...` as its own user, and there is no key to change that. It needs its own copy.
