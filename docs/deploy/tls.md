# TLS

## Which listeners use TLS

One certificate and key (`[tls]` in the config) serve all three TLS listeners:

| Listener | Default | Serves |
| :-- | :-- | :-- |
| `v2.tls_listen` | `0.0.0.0:6870` | MP over TLS |
| `http.tls_listen` | `0.0.0.0:6869` | HTTPS: web UI, HTTP v1 and v2, `/api/v2/ws`, `/mqtt` |
| `mqtt.tls_listen` | `0.0.0.0:8883` | MQTT over TLS |

The plain listeners (6867, 6868, 1883) never use TLS. The server speaks TLS 1.2 and 1.3.

While any of the three TLS listeners is set, the server needs both files, and will not start without them. Make the key file mode 0600 and owned by the user that runs the server. The server checks the mode bits only: a file readable by group or other gives a WARN (a fatal error with `strict_secret_perms = true`). It does not check the owner.

## Reload

After you replace the files, run `sudo systemctl reload ovms-server-x`. New connections get the new certificate. Open connections are not dropped. The log shows `INFO config - - reloaded configuration`. If the new files are bad, you see `ERROR config - - reload refused: ...` and the old certificate stays in use.

## Option 1: your own certificate

Use this if you already have a certificate and key from a CA you trust.

1. The chain file holds your certificate first, then the CA certificates, in PEM. If your CA gave you two files, join them:

   ```sh
   cat your-cert.pem ca-chain.pem > ovms-chain.crt
   ```

2. Install both files. Both belong to the service user (made in [install.md](install.md)), mode 0600:

   ```sh
   sudo install -m 0600 -o ovms-server-x -g ovms-server-x ovms-chain.crt /etc/ovms-server-x/ovms-chain.crt
   sudo install -m 0600 -o ovms-server-x -g ovms-server-x your-key.pem /etc/ovms-server-x/ovms.key
   ```

3. Check `[tls]` in `/etc/ovms-server-x/ovms-server-x.toml` points at them (see [install.md](install.md) step 7).

### A self-signed certificate (a trial only)

Browsers and car modules will not trust it. Use it to try the server. Replace `ovms.example.org` with your host name.

The key must never be readable by others, so set `umask 077` first. Run the commands in a private directory, not in `/etc/ovms-server-x/`. Then install the two files there as in Option 1 step 2, and delete the copies here.

```sh
umask 077
HOST=ovms.example.org
openssl req -x509 -newkey rsa:2048 -nodes -days 365 -keyout ovms.key -out ovms-chain.crt -config <(printf '[req]\ndistinguished_name=dn\nprompt=no\nx509_extensions=v3\n[dn]\nCN=%s\n[v3]\nsubjectAltName=DNS:%s,DNS:localhost,IP:127.0.0.1\nbasicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth\n' "$HOST" "$HOST")
```

Run it in bash or zsh. `umask 077` makes `ovms.key` mode 0600 (check with `ls -l ovms.key`). The certificate must be version 3 (it has the extensions above). A version 1 certificate, which a bare `openssl req -x509` makes on macOS, is refused with `UnsupportedCertVersion`.

Then put the two files in the config directory, owned by the service user with mode 0600, and delete the key from here:

```sh
sudo install -m 0600 -o ovms-server-x -g ovms-server-x ovms-chain.crt /etc/ovms-server-x/ovms-chain.crt
sudo install -m 0600 -o ovms-server-x -g ovms-server-x ovms.key /etc/ovms-server-x/ovms.key
rm ovms.key
```

The certificate holds no secret. Keep `ovms-chain.crt` here if you want to give it to `curl --cacert` ([install.md](install.md) First login).

`tools/dev-cert.sh` in the source tree also makes certificates. It is for development only, and it is not in the tarball. Do not use its certificates in production.

## Option 2: Let's Encrypt with certbot

You need a public host name that points at this server, and port 80 open to the internet while certbot runs. Install certbot with your distribution's package manager.

1. Get the certificate. Port 80 must be free (certbot answers on it itself):

   ```sh
   sudo certbot certonly --standalone -d ovms.example.org
   ```

   If you run a web server on port 80, use its certbot plugin or `--webroot` instead.

2. Make a deploy hook. certbot runs it after every issue and renewal. It copies the files where the server reads them and reloads the server:

```sh
sudo tee /etc/letsencrypt/renewal-hooks/deploy/ovms-server-x.sh >/dev/null <<'EOF'
#!/bin/sh
set -e
live=/etc/letsencrypt/live/ovms.example.org
install -m 0600 -o ovms-server-x -g ovms-server-x "$live/fullchain.pem" /etc/ovms-server-x/ovms-chain.crt
install -m 0600 -o ovms-server-x -g ovms-server-x "$live/privkey.pem" /etc/ovms-server-x/ovms.key
systemctl reload ovms-server-x
EOF
sudo chmod 0755 /etc/letsencrypt/renewal-hooks/deploy/ovms-server-x.sh
```

`fullchain.pem` is your certificate followed by the CA chain, which is the order the server wants.

3. Run the hook once by hand, so the files exist before the first start:

   ```sh
   sudo /etc/letsencrypt/renewal-hooks/deploy/ovms-server-x.sh
   ```

   If the server is not running yet, the `reload` line fails. Start the server (see [install.md](install.md)) and it reads the files. The same happens at a renewal while the server is down: the hook has already copied the files, but `reload` fails and certbot reports a hook failure. Start the server and it reads the new files.

4. Test renewal. A dry run does not call deploy hooks, so also check the timer:

   ```sh
   sudo certbot renew --dry-run
   systemctl list-timers | grep certbot
   ```

   You should see `Congratulations, all simulated renewals succeeded` and a certbot timer.

5. Open the HTTPS port in your browser (`https://ovms.example.org:6869/`). The padlock should be closed.

Let's Encrypt certificates last 90 days. certbot renews them about 30 days before they end.

## File permissions

| File | Mode | Owner |
| :-- | :-- | :-- |
| `/etc/ovms-server-x/ovms.key` | 0600 | `ovms-server-x` |
| `/etc/ovms-server-x/ovms-chain.crt` | 0600 | `ovms-server-x` |

A key file that group or other can read gives `WARN config - - secret file tls.key_file ... is readable by group or other`. With `server.strict_secret_perms = true` it is a fatal error.
