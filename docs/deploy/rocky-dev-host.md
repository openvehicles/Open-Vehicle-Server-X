# Rocky Linux 10 dev host

This page builds `ovms-server-x` from source on a fresh Rocky Linux 10 host (x86_64 or aarch64). It puts Apache 2.4 in front of the server. The server serves the whole website: the web UI at `/`, the forum, support and the API (SPEC 27.1, 27.2). There is no static site and no `/app/` path. It is for a test host. The production layout and its config are in [apache.md](apache.md), and the cutover is in [cutover.md](cutover.md).

Nobody could run these steps on Rocky 10 when this page was written. Each section that names Rocky packages, services or SELinux settings says so once: **(not verified on Rocky 10)**. If a command fails, read the error first. The fix is usually a package name.

Other pages in this folder cover the same ground in general terms: [install.md](install.md), [apache.md](apache.md), [tls.md](tls.md), [systemd.md](systemd.md), [firewall.md](firewall.md), [config.md](config.md), [migrate-from-perl.md](migrate-from-perl.md), [logging.md](logging.md).

## Layout

| Name | Example | What it serves |
| :-- | :-- | :-- |
| `WWW_HOST` | `www.dev.example.org` | Everything goes to the server: the web UI at `/`, the forum (`/forum`), support (`/support`), attachments (`/files`), `/discuss/unsubscribe` and the API (`/api/`). Apache serves no files of its own here. |
| `API_HOST` | `api.dev.example.org` | Everything goes to the server, including `/mqtt`, except `/firmware/` and `/plugins/`, which are static files. Modules and apps use this name for ports 6867 and 6870. |

| Port | Who answers | Notes |
| :-- | :-- | :-- |
| 80, 443 | Apache | Port 80 redirects. 443 serves both hosts. |
| 6868 | Apache (plain HTTP) | Old clients. Forwards to the server on `127.0.0.1:6868`. |
| 6869 | Apache (HTTPS) | Old clients. Same certificate as 443. |
| 6867, 6870 | The server | MP, plain and TLS. Not through Apache. |
| 1883, 8883 | The server | MQTT, plain and TLS. Not through Apache. |

```
browser ──443──> Apache ──http──> 127.0.0.1:6868 ──> ovms-server-x
old client ──6868 / 6869──> Apache ──http──> 127.0.0.1:6868
module / app ──6867, 6870, 1883, 8883 (direct)──> ovms-server-x
```

## Step 0: set the names once

Set these variables at the top of every new shell. All later commands use them. Change the values.

```sh
export WWW_HOST=www.dev.example.org
export API_HOST=api.dev.example.org
export ADMIN_EMAIL=you@example.org        # certbot registration address
export PUBLIC_IP=$(ip -4 route get 1.1.1.1 | sed -n 's/.* src \([0-9.]*\).*/\1/p')
echo "$WWW_HOST $API_HOST $ADMIN_EMAIL $PUBLIC_IP"
```

You should see your two names, your address, and one IPv4 address. If `PUBLIC_IP` is empty or wrong, set it by hand. Apache binds port 6868 to this address, so it must be the address that clients reach. Behind NAT it is the private address of this host.

Both names must resolve to this host (`A` records, and `AAAA` if the host has public IPv6). Check:

```sh
getent hosts "$WWW_HOST" "$API_HOST"
```

You should see this host's address twice. certbot needs this.

The shell fills in `${WWW_HOST}` and the other variables when you paste a command. Files written with `tee` and an unquoted `EOF` get the real names, so open them afterwards and check. Copy commands from the rendered page, not from the raw Markdown: the raw file indents code blocks inside lists.

## Step 1: packages

**(not verified on Rocky 10)** Package names, the EPEL setup, and the Node.js package.

1. Update, and add EPEL (for certbot):

   ```sh
   sudo dnf -y upgrade
   sudo dnf -y install epel-release
   ```

   You should see `Complete!`.

2. Build tools. The server builds `aws-lc-sys` (it needs `cmake`, a C and C++ compiler, and `perl`) and `ring`. SQLite and TLS (`rustls`) come with the crates, so no `openssl-devel` or `sqlite-devel` is needed for the server. The web UI build needs Node.js.

   ```sh
   sudo dnf -y install git gcc gcc-c++ make cmake pkgconf-pkg-config perl-interpreter perl-core \
     tar gzip rsync curl policycoreutils-python-utils
   ```

   If a later `cargo build` asks for `openssl`, add `openssl-devel`. The lock file does not need it.

3. Node.js and npm. `web/package.json` pins Vite 8 and TypeScript 7. Use Node.js 22 or newer (Vite 8 asks for 20.19 or 22.12 and up; check `web/package.json` and the Vite notes if the build complains).

   ```sh
   sudo dnf -y install nodejs npm
   node --version
   npm --version
   ```

   You should see `v22.12` or higher. If `dnf` gives an older Node.js, list the choices with `sudo dnf module list nodejs` (Rocky 10 may not have modules). If none fits, install Node.js 22 from NodeSource and run the three commands again.

4. Apache, TLS module, certbot:

   ```sh
   sudo dnf -y install httpd mod_ssl certbot
   httpd -v
   ```

   You should see `Apache/2.4.` and a number of 2.4.47 or higher. `upgrade=websocket` needs 2.4.47. If `certbot` is not in the repositories, install `python3-certbot` from EPEL, or use the snap or pip route from the Certbot site.


## Step 2: Rust, source, build

**(not verified on Rocky 10)** The build time and memory use. Plan on several GB of RAM and 10 to 20 minutes. Add swap on a small host.

1. Install Rust with rustup. `rust-toolchain.toml` asks for `stable` and `clippy`, and rustup picks that up in the source folder.

   ```sh
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
   . "$HOME/.cargo/env"
   rustc --version
   ```

   You should see `rustc 1.` and a version.

2. Get the source. Pick one way.

   **A. Tarball `ovms-server-x-src.tar.gz`** (copy it to the host first, for example with `scp`):

   ```sh
   mkdir -p ~/src/ovms-server-x
   tar -tzf ovms-server-x-src.tar.gz | head -3
   ```

   If the paths start with one top folder (`something/Cargo.toml`), unpack with `--strip-components=1`. If they start with `Cargo.toml` directly, leave it out:

   ```sh
   tar -xzf ovms-server-x-src.tar.gz -C ~/src/ovms-server-x --strip-components=1
   ```

   **B. Git bundle** (the repository is not pushed anywhere):

   ```sh
   git clone -b next /path/to/ovms-server-x.bundle ~/src/ovms-server-x
   ```

   Then, in both cases:

   ```sh
   cd ~/src/ovms-server-x
   ls Cargo.toml Cargo.lock rust-toolchain.toml web/package.json
   ```

   You should see the four file names, with no error. A bundle needs the branch name that it holds (`git bundle list-heads /path/to/ovms-server-x.bundle` shows it).

3. Build. `crates/ovms-http/build.rs` runs `npm ci` and `npm run build` in `web/`, so the host needs network access to the npm registry. (`OVMS_SKIP_WEB_BUILD=1` skips it, but the server then has no web UI. Do not set it here.)

   ```sh
   cd ~/src/ovms-server-x
   cargo build --release --locked --features ovms-server-x/site,ovms-server-x/forum,ovms-server-x/support
   ```

   You should see `Finished release` after a long time. If it stops with a C error about `cmake` or `perl`, install the package it names and run it again.

4. Check the binary:

   ```sh
   ./target/release/ovms-server-x --version
   ```

   You should see a line like `5.0.20261219-abc1234 +site +forum +support`. If `+site`, `+forum` or `+support` is missing, the `--features` option was wrong. Build again.

## Step 3: install the server

This follows [install.md](install.md). Do not start the server yet: it needs the certificate from step 4.

**(not verified on Rocky 10)** The `useradd` options and `/usr/sbin/nologin`.

1. User, binary, directories:

   ```sh
   cd ~/src/ovms-server-x
   sudo useradd --system --no-create-home --shell /usr/sbin/nologin ovms-server-x
   sudo install -m 0755 target/release/ovms-server-x /usr/local/bin/ovms-server-x
   sudo install -d -m 0750 -o ovms-server-x -g ovms-server-x /etc/ovms-server-x
   sudo install -m 0644 packaging/systemd/ovms-server-x.service /etc/systemd/system/ovms-server-x.service
   sudo systemctl daemon-reload
   ovms-server-x --version
   ```

   You should see the same version line, with `+site +forum +support`. `/var/lib/ovms-server-x` is made by systemd at the first start (`StateDirectory`).

2. Write the config. This is a short file. Every key you leave out has its default, which is the same as in `ovms-server-x.sample.toml`. The MP and MQTT listeners keep their defaults (6867, 6870, 1883, 8883).

   ```sh
   sudo tee /etc/ovms-server-x/ovms-server-x.toml >/dev/null <<EOF
   [server]
   public_name = "OVMS dev host"
   trusted_proxies = ["127.0.0.1/32", "::1/128"]

   [http]
   listen = "127.0.0.1:6868"
   tls_listen = ""
   public_url = "https://${WWW_HOST}"
   ui_path = "/"
   redirect_to_https = false

   [tls]
   chain_file = "/etc/ovms-server-x/ovms-chain.crt"
   key_file = "/etc/ovms-server-x/ovms.key"

   [history]
   backend = "sqlite"

   [auth]
   registration = "open"
   email_verification = "required"
   captcha = "altcha"

   [mail]
   from = "OVMS dev <ovms@${WWW_HOST}>"
   transport = "sink"

   [democar]
   enabled = false

   [support]
   auto_close_days = 14

   [forum]
   EOF
   sudo chown ovms-server-x:ovms-server-x /etc/ovms-server-x/ovms-server-x.toml
   sudo chmod 0600 /etc/ovms-server-x/ovms-server-x.toml
   sudo grep -n 'public_url\|from' /etc/ovms-server-x/ovms-server-x.toml
   ```

   You should see `https://www.dev.example.org` (your name) and the `from` line.

   What the keys do:

   | Key | Why |
   | :-- | :-- |
   | `server.trusted_proxies` | Loopback only. The server then reads `X-Forwarded-For` and `X-Forwarded-Proto` from Apache and from nobody else. |
   | `http.listen`, `http.tls_listen` | Plain HTTP on loopback only. No HTTPS listener: Apache does TLS. |
   | `http.public_url` | The origin of the web UI and the forum. It is used for mail links, passkeys and the `Origin` check. No port. |
   | `http.ui_path` | The web UI is the whole site, at `/` (SPEC 27.1). |
   | `tls.chain_file`, `tls.key_file` | The copies the deploy hook makes (step 4). The MP and MQTT TLS listeners use them. |
   | `history.backend` | The sample turns history on. The built-in default is `none`. |
   | `auth.captcha = "altcha"` | Registration needs a solved proof of work. It needs no outside service. `"off"` turns it off. |
   | `mail.transport = "sink"` | Writes each mail as an `.eml` file and sends nothing. See below for a real relay. |
   | `[support]`, `[forum]` | Read only by a build with those features. Support keys: `auto_close_days`, `module_summary_timeout_s` (how long a ticket waits for the module summary, seconds, default 20). Forum key: `gravatar` (avatars on post authors, default true). With it on, the server makes outbound HTTPS requests to `gravatar.com`; egress filtering must allow it ([firewall.md](firewall.md)). |

3. To send real mail, replace the `[mail]` block with an SMTP relay. Keys: `transport`, `smtp_host`, `smtp_port`, `smtp_tls` (`starttls`, `tls` or `none`), `username`, `password_file`.

   ```toml
   [mail]
   from = "OVMS dev <ovms@www.dev.example.org>"
   transport = "smtp"
   smtp_host = "smtp.example.org"
   smtp_port = 587
   smtp_tls = "starttls"
   username = "ovms"
   password_file = "/etc/ovms-server-x/mail-password"
   ```

   Make the password file with `sudo install -m 0600 -o ovms-server-x -g ovms-server-x /dev/null /etc/ovms-server-x/mail-password`, then write the password into it. A changed `mail.*` file path is read at start only, so restart the server after you change one.

   With the sink, the mails land in `/var/lib/ovms-server-x/data/mail-sink/` (the default `sink_dir` is `<data_dir>/mail-sink`). Read them with `sudo ls -t /var/lib/ovms-server-x/data/mail-sink/`.

## Step 4: certificate

One certificate covers both names. Apache uses it on 443 and 6869. The server uses a copy of it on 6870 and 8883, for `API_HOST`. The deploy hook follows [tls.md](tls.md) and [apache.md](apache.md), with `httpd` for `apache2`.

**(not verified on Rocky 10)** The `httpd` service name, the SELinux labels on `/var/www/certbot`, and the certbot package.

1. Write the port 80 part of `/etc/httpd/conf.d/ovms.conf`. It answers the certbot challenge first. Step 5 adds the rest to the same file.

   ```sh
   sudo mkdir -p /var/www/certbot /var/www/ovms-api/firmware /var/www/ovms-api/plugins
   sudo tee /etc/httpd/conf.d/ovms.conf >/dev/null <<EOF
   # ovms.conf, part A: port 80

   <VirtualHost *:80>
     ServerName ${WWW_HOST}

     Alias /.well-known/acme-challenge/ /var/www/certbot/.well-known/acme-challenge/
     <Directory /var/www/certbot/.well-known/acme-challenge/>
       Require all granted
     </Directory>

     RewriteEngine On
     RewriteCond %{REQUEST_URI} !^/\.well-known/acme-challenge/
     RewriteRule ^ https://${WWW_HOST}%{REQUEST_URI} [R=301,L]
   </VirtualHost>

   <VirtualHost *:80>
     ServerName ${API_HOST}

     Alias /.well-known/acme-challenge/ /var/www/certbot/.well-known/acme-challenge/
     <Directory /var/www/certbot/.well-known/acme-challenge/>
       Require all granted
     </Directory>

     # OTA firmware and plugins stay on plain HTTP, no redirect (SPEC 27.4).
     # Modules may not follow a redirect.
     Alias /firmware/ /var/www/ovms-api/firmware/
     Alias /plugins/  /var/www/ovms-api/plugins/
     <Directory /var/www/ovms-api>
       Options Indexes
       Require all granted
     </Directory>

     RewriteEngine On
     RewriteCond %{REQUEST_URI} !^/\.well-known/acme-challenge/
     RewriteCond %{REQUEST_URI} !^/(firmware|plugins)/
     RewriteRule ^ https://${API_HOST}%{REQUEST_URI} [R=301,L]
   </VirtualHost>
   EOF
   sudo restorecon -R /var/www
   sudo firewall-cmd --permanent --add-service=http --add-service=https
   sudo firewall-cmd --reload
   sudo httpd -t
   sudo systemctl enable --now httpd
   curl -sI "http://${WWW_HOST}/" | head -3
   ```

   You should see `Syntax OK`, then `HTTP/1.1 301 Moved Permanently` and a `Location: https://...` line.

2. Get the certificate for both names:

   ```sh
   sudo certbot certonly --webroot -w /var/www/certbot --cert-name "${WWW_HOST}" \
     -d "${WWW_HOST}" -d "${API_HOST}" -m "${ADMIN_EMAIL}" --agree-tos --no-eff-email
   ```

   You should see `Successfully received certificate`. The files are in `/etc/letsencrypt/live/${WWW_HOST}/`. If it fails with a connection error, check that port 80 is open from the internet and that both names resolve here. For a host that is not on the internet, use the DNS challenge or your own CA instead, and write the two files by hand.

3. Make the deploy hook. certbot runs it after each issue and renewal. It copies the files for the server and reloads both.

   ```sh
   sudo tee /etc/letsencrypt/renewal-hooks/deploy/ovms-server-x.sh >/dev/null <<EOF
   #!/bin/sh
   set -e
   install -m 0600 -o ovms-server-x -g ovms-server-x /etc/letsencrypt/live/${WWW_HOST}/fullchain.pem /etc/ovms-server-x/ovms-chain.crt
   install -m 0600 -o ovms-server-x -g ovms-server-x /etc/letsencrypt/live/${WWW_HOST}/privkey.pem /etc/ovms-server-x/ovms.key
   systemctl reload ovms-server-x || true
   systemctl reload httpd
   EOF
   sudo chmod 0755 /etc/letsencrypt/renewal-hooks/deploy/ovms-server-x.sh
   sudo /etc/letsencrypt/renewal-hooks/deploy/ovms-server-x.sh
   sudo ls -l /etc/ovms-server-x/
   ```

   You should see `ovms-chain.crt` and `ovms.key`, both `-rw-------` and owned by `ovms-server-x`. The first line of the hook must be `#!/bin/sh`. Check with `head -1`.

4. Renewal. A dry run does not call deploy hooks, so also look at the timer:

   ```sh
   sudo certbot renew --dry-run
   systemctl list-timers | grep -i certbot
   ```

   You should see `Congratulations, all simulated renewals succeeded`, and a certbot timer. If there is no timer, enable it: `sudo systemctl enable --now certbot-renew.timer` (the unit name may differ).

## Step 5: Apache, SELinux, firewall

**(not verified on Rocky 10)** The SELinux boolean and port types, the module list, the default MPM, the file names in `/etc/httpd/`, and the firewalld service names.

1. Allow Apache to listen on 6868 and 6869, and to connect to the server on its local port. SELinux stops both by default. Giving the two ports the `http_port_t` type allows both, so the production host sets only the labels and leaves `httpd_can_network_connect` off (owner decision, [cutover.md](cutover.md) T-5 item 3). This dev host also turns the boolean on, so that a reverse proxy to any local port works whatever the labels say; `httpd_can_network_connect` is needed by a proxy to a local port that has no `http_port_t` label:

   ```sh
   sudo setsebool -P httpd_can_network_connect 1
   sudo semanage port -a -t http_port_t -p tcp 6868 || sudo semanage port -m -t http_port_t -p tcp 6868
   sudo semanage port -a -t http_port_t -p tcp 6869 || sudo semanage port -m -t http_port_t -p tcp 6869
   getsebool httpd_can_network_connect
   sudo semanage port -l | grep '^http_port_t'
   ```

   You should see `httpd_can_network_connect --> on`, and `6868` and `6869` in the `http_port_t` list. To test the production setting, run `sudo setsebool -P httpd_can_network_connect 0` and check that Apache still proxies.

2. Check that the modules are there. `proxy`, `proxy_http`, `headers`, `rewrite`, `ssl` and `alias` should load from `/etc/httpd/conf.modules.d/`:

   ```sh
   sudo httpd -M 2>/dev/null | grep -E 'proxy_module|proxy_http_module|headers_module|rewrite_module|ssl_module|alias_module|mpm_'
   ```

   You should see all six modules and `mpm_event_module`.

3. Add part B to `/etc/httpd/conf.d/ovms.conf`. This is one block. Read it first:

   - `Listen ${PUBLIC_IP}:6868` names the address. A wildcard `Listen 6868` would also take `127.0.0.1:6868` and clash with the server. Ports 443 and 6869 may use a wildcard. If the host has public IPv6, add a second `Listen [address]:6868` and a second VirtualHost for it.
   - On 6868 the header is `X-Forwarded-Proto "http"`, so the server sets no `Secure` cookie there, and there is no redirect.
   - `ProxyPass` lines for `/api/v2/ws` and `/mqtt` come before `/`.
   - The `WWW_HOST` site forwards everything, `/discuss/unsubscribe` and `/files` included. There is no `/discuss/assets/` or `/app/` path. The legacy Drupal redirects of SPEC 27.3 are not in this test config; the full set is in [apache.md](apache.md) ("openvehicles.com").
   - `ProxyTimeout 3600` keeps idle WebSockets open. The server pings every 20 s and closes a silent connection after 60 s.
   - `LimitRequestBody 10551296` on `/files` is `limits.attachment_max_bytes` (10485760, the default) plus 64 KiB. Change both if you change that key.
   - Apache loads `ovms.conf` before `ssl.conf` (alphabetical), so the 443 site here is the default for 443.
   - The server sends its own `Content-Security-Policy` and other security headers. Apache adds none.

   ```sh
   sudo tee -a /etc/httpd/conf.d/ovms.conf >/dev/null <<EOF

   # ovms.conf, part B: HTTPS and the old ports

   Listen ${PUBLIC_IP}:6868
   Listen 6869 https

   # ---- 443: WWW_HOST, everything to the server (web UI at /) ----
   <VirtualHost *:443>
     ServerName ${WWW_HOST}

     SSLEngine on
     SSLCertificateFile    /etc/letsencrypt/live/${WWW_HOST}/fullchain.pem
     SSLCertificateKeyFile /etc/letsencrypt/live/${WWW_HOST}/privkey.pem

     ProxyPreserveHost On
     ProxyAddHeaders   On
     ProxyTimeout      3600
     RequestHeader set X-Forwarded-Proto "https"

     <Location /files>
       LimitRequestBody 10551296
     </Location>

     # WebSockets first.
     ProxyPass /api/v2/ws http://127.0.0.1:6868/api/v2/ws upgrade=websocket
     ProxyPass /mqtt      http://127.0.0.1:6868/mqtt      upgrade=websocket
     ProxyPass /          http://127.0.0.1:6868/
     ProxyPassReverse /   http://127.0.0.1:6868/
   </VirtualHost>

   # ---- 443: API_HOST, everything to the server except /firmware/ and /plugins/ ----
   <VirtualHost *:443>
     ServerName ${API_HOST}

     SSLEngine on
     SSLCertificateFile    /etc/letsencrypt/live/${WWW_HOST}/fullchain.pem
     SSLCertificateKeyFile /etc/letsencrypt/live/${WWW_HOST}/privkey.pem

     ProxyPreserveHost On
     ProxyAddHeaders   On
     ProxyTimeout      3600
     RequestHeader set X-Forwarded-Proto "https"

     # Static OTA and plugin files (SPEC 27.4), no redirect.
     Alias /firmware/ /var/www/ovms-api/firmware/
     Alias /plugins/  /var/www/ovms-api/plugins/
     <Directory /var/www/ovms-api>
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
     ServerName ${API_HOST}

     SSLEngine on
     SSLCertificateFile    /etc/letsencrypt/live/${WWW_HOST}/fullchain.pem
     SSLCertificateKeyFile /etc/letsencrypt/live/${WWW_HOST}/privkey.pem

     ProxyPreserveHost On
     ProxyAddHeaders   On
     ProxyTimeout      3600
     RequestHeader set X-Forwarded-Proto "https"

     ProxyPass /api/v2/ws http://127.0.0.1:6868/api/v2/ws upgrade=websocket
     ProxyPass /mqtt      http://127.0.0.1:6868/mqtt      upgrade=websocket
     ProxyPass /          http://127.0.0.1:6868/
     ProxyPassReverse /   http://127.0.0.1:6868/
   </VirtualHost>

   # ---- 6868: old plain HTTP port, no redirect, no Secure cookie ----
   <VirtualHost ${PUBLIC_IP}:6868>
     ServerName ${API_HOST}

     ProxyPreserveHost On
     ProxyAddHeaders   On
     ProxyTimeout      3600
     RequestHeader set X-Forwarded-Proto "http"

     ProxyPass /api/v2/ws http://127.0.0.1:6868/api/v2/ws upgrade=websocket
     ProxyPass /mqtt      http://127.0.0.1:6868/mqtt      upgrade=websocket
     ProxyPass /          http://127.0.0.1:6868/
     ProxyPassReverse /   http://127.0.0.1:6868/
   </VirtualHost>
   EOF
   sudo restorecon -R /var/www
   sudo httpd -t
   ```

   You should see `Syntax OK`. The `WWW_HOST` and `API_HOST` sites are the short form of the production config of [apache.md](apache.md). If you see `AH00526` or `Invalid command 'RequestHeader'`, a module is missing (check with step 2).

4. Apache worker limits. The defaults are enough for the test checklist. For the stage 4 load test, each proxied WebSocket holds one Apache connection, and the server caps are 1500 HTTP and 1000 WebSocket connections (`limits.http_connections`, `limits.ws_connections`). Cover them with these (about 2500 workers):

   ```sh
   sudo tee /etc/httpd/conf.d/ovms-mpm.conf >/dev/null <<'EOF'
   <IfModule mpm_event_module>
     ServerLimit           100
     ThreadsPerChild       25
     MaxRequestWorkers     2500
   </IfModule>
   EOF
   ```

   This takes memory. Skip this file on a small host and use the defaults. `ServerLimit` and `ThreadsPerChild` need a full restart, not a reload.

5. Firewall. Open the web ports (done in step 4) and the direct ports. 6868 and 6869 are Apache's. They are open on purpose, for the old clients:

   ```sh
   sudo firewall-cmd --permanent --add-port=6867/tcp --add-port=6868/tcp --add-port=6869/tcp \
     --add-port=6870/tcp --add-port=1883/tcp --add-port=8883/tcp
   sudo firewall-cmd --reload
   sudo firewall-cmd --list-all
   ```

   You should see `http https` in `services`, and the six ports in `ports`. See [firewall.md](firewall.md).

6. Start the server, then reload Apache:

   ```sh
   sudo systemctl enable --now ovms-server-x
   sudo systemctl restart httpd
   systemctl is-active ovms-server-x httpd
   sudo journalctl -u ovms-server-x -n 30 --no-pager -o cat
   sudo ss -ltn | grep -E ':(80|443|6867|6868|6869|6870|1883|8883) '
   ```

   You should see `active` twice. The journal shows `initial admin password written to ./data/initial-admin-password`, no `ERROR`, and six `listening` lines. The `ss` output shows `127.0.0.1:6868` (the server), your `PUBLIC_IP:6868` (Apache), and the other ports. If the server stops at once, the last line starts with `ERROR config` and names the key.

7. Check the front:

   ```sh
   curl -sI "https://${API_HOST}/" | head -5
   curl -s "https://${API_HOST}/api/v2" | head -c 300; echo
   curl -sI "http://${API_HOST}:6868/api/v2" | head -3
   curl -sI "https://${API_HOST}:6869/api/v2" | head -3
   ```

   You should see `HTTP/1.1 200` or `404` from the server, with no certificate error, and JSON from `/api/v2` that includes `features` with `site`, `forum` and `support`. If you get `502`, see the troubleshooting table.

## Step 6: no static site

There is nothing to build here. The website is the web UI inside the server binary (SPEC 27.1): the landing pages (`/`, `/aboutus`, `/buy`, `/users`, `/developers`, `/privacypolicy`) are React pages of the `site` feature, and their images are in the binary. A build without `site` has no landing pages. There is no Zola site, no `openvehicles-www` repository, no document root for `WWW_HOST` and no `/app/` path. Go to step 7.

Check that the build has the real UI and not the placeholder. In the source folder:

```sh
grep -q "UI build skipped" web/dist/index.html && echo PLACEHOLDER
```

It must print nothing. If it prints `PLACEHOLDER`, the build skipped the UI (check Node.js, step 1) and the site will be empty. Rebuild (step 2).

## Step 7: first admin, and the import from the Perl database

1. Read the first admin password. Do the first login over HTTPS (see [install.md](install.md), "First login"):

   ```sh
   sudo cat /var/lib/ovms-server-x/data/initial-admin-password
   ```

   You should see one line of 20 characters. Open `https://WWW_HOST/sign-in` (your name), sign in as `admin`, and set a new password when the server asks. Then:

   ```sh
   sudo rm /var/lib/ovms-server-x/data/initial-admin-password
   ```

2. Optional: import the data of a Perl OVMS server. Follow [migrate-from-perl.md](migrate-from-perl.md). In short: stop the server, make a read-only database account on the Perl database, and put its password in a file that only the service user reads. Then run the dry run first:

   ```sh
   sudo systemctl stop ovms-server-x
   sudo install -m 0600 -o ovms-server-x -g ovms-server-x /dev/null /etc/ovms-server-x/perl-db.pass
   sudo -u ovms-server-x sh -c 'cat > /etc/ovms-server-x/perl-db.pass'   # type the password, then Ctrl-D
   sudo -u ovms-server-x ovms-server-x import-perl \
     --config /etc/ovms-server-x/ovms-server-x.toml \
     --from mysql://ovms_ro@perl-db.example.org:3306/ovms_server \
     --password-file /etc/ovms-server-x/perl-db.pass \
     --dry-run
   ```

   You should see a report with counts and no write. Read it. If it is right, run the same command without `--dry-run` (add `--history` if you want history), then:

   ```sh
   sudo systemctl start ovms-server-x
   sudo rm /etc/ovms-server-x/perl-db.pass
   ```

   The Perl database needs TLS. Do not run `import-perl` on a host that holds real users unless you mean to. The import never writes to the Perl database, but it does write to this one.

## Step 8: test checklist for the final test

Use two ordinary accounts. Call them `owner` and `engineer`. `admin` is the account from step 7. Use a private browser window for each, so the cookies do not mix. With `transport = "sink"`, every mail the steps below mention is a file in `/var/lib/ovms-server-x/data/mail-sink/`. Open the newest one with `sudo cat` and follow its link.

Tick each line.

**Web UI and accounts**

1. Open `https://WWW_HOST/` (your name). The home page loads, in the site frame: a top bar with Home, About Us, Users, Developers, Buy, Forums and Sign in, and Documentation and Service Status in the footer (SPEC 15.1). Open `/aboutus`, `/buy`, `/users` and `/developers`. An unknown path such as `/home` shows the home page in a `site` build. In a build without `site` it goes to `/forum`.
2. Open `https://WWW_HOST/sign-in`. The sign-in page loads, with no error in the browser tools. There is no `/app/` path.
3. Register `owner`. The CAPTCHA widget shows and solves. The mail (in the sink, or in the inbox) holds a verification link on `https://WWW_HOST/verify-email...`. Open it. The account is verified.
4. Register `engineer` the same way.
5. Sign in as `owner`. The cookie `ovms_session` shows `Secure` and `HttpOnly` in the browser tools.
6. Sign in as `admin`. Open **Admin**, then **Users**. Find `engineer` and give the account the `support` flag. (This is the only place flags are set.)

**Forum**

7. As `owner`, open `/forum`. Start a thread. A new account may be limited (see `new_account_hours`). If the post is refused, wait or change the limit in `[limits]`.
8. As `engineer`, reply. As `owner`, check that the reply shows, and that a mail (sink or inbox) went out to a follower.
9. Search the forum. Attach an image to a post and see it inline.

**Support, grant and access**

10. As `owner`, add a vehicle (**Vehicles**, then **Add vehicle**). Note the module password.
11. As `owner`, open `/support/new`. Write a title and a body. Attach a log file (a `.log` or `.txt` file under 10 MiB). Link the vehicle from the list. Send it.
12. As `owner`, a file over 10 MiB is refused. A 9 MiB file works. Apache must not answer `413` for it.
13. As `engineer`, open `/support`. The ticket shows. Take it (assign it to yourself). As `owner`, the ticket shows the assignee.
14. As `owner`, on the ticket open the grant panel (**Give engineer access to the vehicle**). Choose 48 hours, read only. Send it.
15. As `engineer`, open the vehicle from the ticket or **Vehicles**. You see the Status, Metrics and History tabs. You see no Vehicle, Notify, Apps or Access tab, and no command buttons.
16. As `owner`, the ticket shows what the engineer did, and the vehicle's **Access** tab lists the engineer's access.
17. As `owner`, close the ticket. The grant ends. As `engineer`, the vehicle is gone from the list, and `/api/v2/vehicles/<id>` answers `403` or `404`.
18. As a third account (or signed out), open the ticket's URL. It answers `404`.

**Modules, MQTT, old clients, apps**

19. A module: set its server to `API_HOST`, port 6870 with TLS (or 6867 without), vehicle id and the module password from step 10. The vehicle comes online. The server journal shows its address.
20. MQTT over TLS on 8883, with your own credentials:

    Do not put the password on the command line: `ps` and the shell history would show it. Read it into a variable and hand it over in a private config file (`mosquitto_sub` reads `$XDG_CONFIG_HOME/mosquitto_sub`):

    ```sh
    read -rs -p 'owner password: ' OWNERPW; echo
    export XDG_CONFIG_HOME="$(mktemp -d)"
    ( umask 077; printf -- '-u owner\n-P %s\n' "$OWNERPW" > "$XDG_CONFIG_HOME/mosquitto_sub" )
    mosquitto_sub -h "$API_HOST" -p 8883 --capath /etc/pki/tls/certs -t '#' -v -C 1
    rm -rf "$XDG_CONFIG_HOME"
    ```

    Keep `OWNERPW` for the next steps, and `unset OWNERPW` at the end of the checks.

    You should see a message and no TLS error. (On Rocky the CA bundle is `/etc/pki/tls/certs/ca-bundle.crt`. Use `--cafile` with it if `--capath` fails.)

21. The same certificate is on both direct ports:

    ```sh
    for p in 6870 8883; do
      openssl s_client -connect "${API_HOST}:${p}" -servername "${API_HOST}" </dev/null 2>/dev/null | openssl x509 -noout -issuer -dates
    done
    ```

22. Old clients, HTTP v1. Never send a password to plain HTTP on 6868: it crosses the network in the clear, and a query string lands in logs. Do not put it on the command line either. Test the two TLS routes, with `curl` reading the request from a config on stdin (`-K -`), so the password is not in `ps`. The password must not contain `"` or `\`. Use a test account. Add `--cacert` with your CA file if the certificate does not verify; do not use `-k`.

    ```sh
    for u in "https://${API_HOST}:6869/api/vehicles" "https://${API_HOST}/api/v1/vehicles"; do
      printf 'url = "%s?username=owner&password=%s"\n' "$u" "$OWNERPW" | curl -s -K -
      echo
    done
    unset OWNERPW
    ```

    You should see the same JSON list of the owner's vehicles on both. For 6868 check only that it reaches the server, with no password: `curl -sI "http://${API_HOST}:6868/api/v2" | head -3` answers `200`.

23. On 6868, the session cookie has no `Secure` flag, and there is no redirect. This follows from `X-Forwarded-Proto "http"` in the 6868 VirtualHost (see the note on the 6868 VirtualHost in the Apache step). Read it from the config. Do not log in over plain HTTP to prove it with a real password. If you want to see it live, use a throw-away test account whose password you do not use anywhere else, and expect it to be in the Apache log and on the wire.

24. The apps (Android and iOS) against `API_HOST`: set the server to `API_HOST`, TLS on, and sign in with `owner`. The vehicle list and live data show. The menu names differ by app version.

25. OTA files (if you kept them): put a file in `/var/www/ovms-api/firmware/` and fetch it over HTTP and HTTPS from `API_HOST`. There is no redirect.

    ```sh
    echo test | sudo tee /var/www/ovms-api/firmware/test.txt
    sudo restorecon -R /var/www/ovms-api
    curl -si "http://${API_HOST}/firmware/test.txt" | head -3
    curl -si "https://${API_HOST}/firmware/test.txt" | head -3
    ```

26. WebSocket: leave the web UI open on a vehicle for 3 minutes. Live values keep updating and no "connection lost" banner shows.

## Step 9: troubleshooting

| Symptom | Cause and fix |
| :-- | :-- |
| Apache cannot reach the server, `AH01114` or `502 Bad Gateway`, and the server runs | SELinux. Run `getsebool httpd_can_network_connect`. It must be `on`. Also `sudo ausearch -m avc -ts recent`. |
| `502 Bad Gateway`, the server is down | `systemctl status ovms-server-x`. `ss -ltn \| grep 6868` must show `127.0.0.1:6868`. |
| Apache will not start. `httpd -t` is fine. `journalctl -u httpd` says `Permission denied` for `:6868` or `:6869` | SELinux port label. Run the `semanage port` lines from step 5. |
| Apache will not start: `Address already in use` on 6868 | `Listen 6868` has no address, or another `Listen` line with a wildcard exists. Use `Listen ${PUBLIC_IP}:6868`. Check `grep -rn 'Listen' /etc/httpd/`. |
| Apache will not start: `SSLCertificateFile ... does not exist` | Part B was added before step 4 ran. Check `ls /etc/letsencrypt/live/`. |
| Any other odd failure that works with `setenforce 0` | SELinux. `sudo ausearch -m avc -ts recent`, or `sudo journalctl -t setroubleshoot`. Do not leave SELinux off. Turn it back on with `sudo setenforce 1`. |
| `403 forbidden` on sign-in, registration or a post (Origin) | The browser's `Origin` does not match `http.public_url`. Check `public_url` has the scheme and host of the page (`https://WWW_HOST`, no port), and `ProxyPreserveHost On`. Reload: `sudo systemctl reload ovms-server-x`. |
| `403 forbidden` only on `API_HOST` pages | The web UI is for `WWW_HOST`. A cookie session from another origin fails. Use a bearer token, or sign in on `WWW_HOST`. |
| Session cookie has no `Secure` flag on 443 | `server.trusted_proxies` does not list the address Apache connects from, or `X-Forwarded-Proto` is missing. `public_url` should start with `https://`. |
| Every request logs `127.0.0.1` | `trusted_proxies` is empty or wrong. |
| WebSocket drops after about 60 s | `ProxyTimeout` is too low, or a `ProxyPass /` line is above the `ws` line. Use `ProxyTimeout 3600`. The server closes a client that is silent for `limits.ws_idle_seconds` (60). |
| `/api/v2/ws` answers with a page, not `101` | The `ws` line is below `/`, or Apache is older than 2.4.47. |
| Upload gives `413` | `LimitRequestBody` on `/files` is lower than the file, or `limits.attachment_max_bytes` is. Both are 10 MiB (plus 64 KiB in Apache) by default. |
| `/forum` or `/support` answers `404` | The build has no feature. `ovms-server-x --version` must show `+site +forum +support`. |
| `/aboutus` or `/buy` opens the forum, not the landing page | The build has no `site` feature. Build with `--features ovms-server-x/site,ovms-server-x/forum,ovms-server-x/support`. |
| The home page is blank, or a UI path answers `404` | `http.ui_path` is not `"/"`, or the `ProxyPass /` line is missing from the `WWW_HOST` site. |
| The certificate expired on 6870 or 8883, the web is fine | The server keeps its old copy. Run the deploy hook by hand, then `sudo systemctl reload ovms-server-x`. |
| `WARN ... tls.key_file ... is readable by group or other` | The key copy is not 0600. The hook uses `install -m 0600`. |
| `mail.smtp_host is empty` and registration closed | You chose `transport = "smtp"` with no host. Use the sink, or set the host. |
| No mail arrives | With the sink: look in `/var/lib/ovms-server-x/data/mail-sink/`. With SMTP: `sudo journalctl -u ovms-server-x \| grep -i mail`. |
| `dnf` cannot find a package | The name differs on Rocky 10, or a repository is off. `sudo dnf search <name>`, and `sudo dnf config-manager --set-enabled crb` (CodeReady Builder) if a development package is missing. |

## Open points

- None of the Rocky-specific steps (package names, Node.js stream, certbot package, SELinux boolean and port types, firewalld services, module list) were run on Rocky 10.
- There is no config key to pick the attachment directory. Files go to `<data_dir>/files`, so back up `/var/lib/ovms-server-x/data/files` with the database ([backup.md](backup.md)).
- There is no key to bind the MP and MQTT listeners to one address only. They use the defaults (all interfaces).
- Mail has no test command. With the sink, the only check is the files in the sink folder.
- The legacy Drupal redirects of SPEC 27.3 (`/user/register`, `/node/<nid>`, `/forum/active`, `/search/node` and the others) are not in this test `ovms.conf`. The full set, with the map file made by the import, is in [apache.md](apache.md) ("openvehicles.com").
- The deploy hook has no check that `certbot` renamed the lineage. It assumes `--cert-name WWW_HOST`.
- fail2ban for the Apache ports (443, 6868, 6869) is not set up here. See [logging.md](logging.md) and [apache.md](apache.md).
