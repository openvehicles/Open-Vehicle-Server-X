# Install on Linux

This page installs the release tarball on a Linux box with systemd. Run the commands as a user with `sudo`.

## Where things go

| What | Where |
| :-- | :-- |
| Binary | `/usr/local/bin/ovms-server-x` |
| Config | `/etc/ovms-server-x/ovms-server-x.toml` (owned by `ovms-server-x`, mode 0600) |
| Certificate and key | `/etc/ovms-server-x/ovms-chain.crt` and `/etc/ovms-server-x/ovms.key` (owned by `ovms-server-x`, mode 0600) |
| Data (databases, keys) | `/var/lib/ovms-server-x/data/` |
| Service unit | `/etc/systemd/system/ovms-server-x.service` |

The unit runs the server with `/var/lib/ovms-server-x` as its working directory and its only writable path. The default `data_dir` is `./data`, so the data lands in `/var/lib/ovms-server-x/data/`. Do not change `data_dir` unless you also change the unit.

## Steps

1. Download the tarball for your computer and its `.sha256` file from the [releases page](https://github.com/openvehicles/Open-Vehicle-Server-X/releases). Check them:

   ```sh
   sha256sum -c ovms-server-x-*.tar.gz.sha256
   ```

   You should see `...tar.gz: OK`.

2. Unpack. The archive has no top folder:

   ```sh
   mkdir ovms-release && tar -xzf ovms-server-x-*.tar.gz -C ovms-release && cd ovms-release
   ls
   ```

   You should see `LICENSE`, `docs`, `ovms-server-x`, `ovms-server-x.sample.toml` and `packaging`.

3. Make the service user. The unit runs the server as the fixed user `ovms-server-x`. Make it once:

   ```sh
   sudo useradd --system --no-create-home --shell /usr/sbin/nologin ovms-server-x
   ```

4. Install the binary and check it:

   ```sh
   sudo install -m 0755 ovms-server-x /usr/local/bin/ovms-server-x
   ovms-server-x --version
   ```

   You should see the version you downloaded, for example `5.0.1`.

5. Install the config:

   ```sh
   sudo install -d -m 0750 -o ovms-server-x -g ovms-server-x /etc/ovms-server-x
   sudo install -m 0600 -o ovms-server-x -g ovms-server-x ovms-server-x.sample.toml /etc/ovms-server-x/ovms-server-x.toml
   ```

6. Get a certificate and key. Follow [tls.md](tls.md), then come back. You need the two files in `/etc/ovms-server-x/`, owned by `ovms-server-x` with mode 0600. (To start once without a certificate, skip this step and see "First login" below.)

7. Edit `/etc/ovms-server-x/ovms-server-x.toml`. Set at least:

   ```toml
   [tls]
   chain_file = "/etc/ovms-server-x/ovms-chain.crt"
   key_file = "/etc/ovms-server-x/ovms.key"

   [http]
   public_url = "https://ovms.example.org:6869"
   ```

   `public_url` is the address people type in the browser. The HTTPS listener is on port 6869, so write `:6869` unless a reverse proxy in front gives you the plain `https://ovms.example.org` (see [reverse-proxy.md](reverse-proxy.md)). The server compares the browser `Origin` with it for every state-changing request made with the web session cookie, so a wrong port makes those requests fail with `403 forbidden`. Requests with a bearer token are not checked this way.

   To change a port or an address, edit the listen keys in the same file: `v2.listen`, `v2.tls_listen`, `mqtt.listen`, `mqtt.tls_listen`, `http.listen`, `http.tls_listen`. They are listed in [config.md](config.md). A change needs a restart, not a reload.

   For the first login, bind the plain HTTP listener to this machine only, so it is not open to the network: `[http] listen = "127.0.0.1:6868"`. [config.md](config.md) explains the rest. The sample turns the demo car on. Set `[democar] enabled = false` if you do not want it.

8. Install the unit. It already sets `User=ovms-server-x`, `Group=ovms-server-x` and `LimitNOFILE=65536`, so it needs no drop-in file:

   ```sh
   sudo install -m 0644 packaging/systemd/ovms-server-x.service /etc/systemd/system/ovms-server-x.service
   sudo systemctl daemon-reload
   ```

9. Start it:

   ```sh
   sudo systemctl enable --now ovms-server-x
   sudo systemctl status ovms-server-x
   sudo journalctl -u ovms-server-x -n 30 --no-pager -o cat
   ```

   You should see `active (running)`. In the journal you should see `store ... sqlite`, `auth ... initial admin password written to ./data/initial-admin-password`, `version ...`, and one `listening ...` line for each of the six listeners. If the server stops at once, the last line starts with `ERROR config` and says which file or key is wrong.

   WARN lines such as `http.public_url is empty` or `mail.smtp_host is empty; registration is closed` are normal until you set those keys.

## First login

1. Read the password the server made for `admin`:

   ```sh
   sudo cat /var/lib/ovms-server-x/data/initial-admin-password
   ```

   It is one line, 20 characters. It is never written to the log. The file is mode 0600.

2. Sign in as `admin`. Do this only over https, or from the server itself. The web UI at `https://<host>:<port>/` (for example `https://ovms.example.org:6869/`, or your reverse proxy address) does the two calls below for you. Use the calls if you have no browser.

   - Over https: use the TLS listener. With a certificate from a CA you trust, no extra option is needed. With the self-signed certificate from [tls.md](tls.md), give `curl` that certificate as the CA, and use a host name it covers:

     ```sh
     curl --cacert ovms-chain.crt -X POST https://ovms.example.org:6869/api/v2/auth/login \
       -H 'Content-Type: application/json' \
       -d '{"username":"admin","password":"<the password from step 1>"}'
     ```

     The answer holds `access_token`. (`ovms-chain.crt` is a copy of the certificate file that you can read. The one in `/etc/ovms-server-x/` is mode 0600.)
   - The web UI asks for the session cookie instead: `POST /api/v2/auth/login` with `"session": true` in the body. The call is the same.
   - With a first start that has no certificate yet: set all three `tls_listen` keys to `""` and `http.listen = "127.0.0.1:6868"` (see "To run with no TLS at all" in [config.md](config.md)). Then use an SSH tunnel from your own machine, and open `http://127.0.0.1:6868/` there, or send the same login to it:

     ```sh
     ssh -N -L 6868:127.0.0.1:6868 you@ovms.example.org
     ```

   Never type the initial admin password into `http://<host>:6868/` across a network. Plain http sends it, and the new password, in the clear.

3. The server forces a password change. Until you change it, the account can do nothing else: every other call answers `403 password_change_required`. Choose a password of at least 10 characters that is not `admin`. In the web UI it asks you. With the API:

   ```sh
   curl --cacert ovms-chain.crt -X PUT https://ovms.example.org:6869/api/v2/me/password \
     -H "Authorization: Bearer $ACCESS_TOKEN" -H 'Content-Type: application/json' \
     -d '{"current_password":"<the old password>","new_password":"<the new password>"}'
   ```

   `$ACCESS_TOKEN` is the `access_token` from the login answer. The full API reference is `docs/api/` in the source repository. The tarball does not ship it.

4. Delete the file. The server does not do it for you:

   ```sh
   sudo rm /var/lib/ovms-server-x/data/initial-admin-password
   ```

The server makes the `admin` account only when the user table is empty. A restart does not make a second one.

## Add a vehicle and get its module password

Any signed-in user can add a vehicle through the API (`vehicles.create`). In the web UI, any signed-in user adds a vehicle with **Vehicles**, then **Add vehicle**. Admins can also use **Admin**, then **Vehicles**.

1. In the web UI open **Admin**, then **Vehicles**, then **Add vehicle**.
2. Fill in **Vehicle ID** (letters, digits, `.`, `_`, `-`; up to 32 characters; unique without regard to case). Fill in **Name** if you like. Put the owner's username in **Owner**. The owner cannot be the demo user.
3. Fill in **Password** to choose your own module password: 1 to 255 characters, printable ASCII, no spaces. Leave it empty and the server makes one.
4. Press **Create vehicle**. The server shows the password once, whether you chose it or not. Copy it, tick **I have copied and saved this password**, and close the box.
5. In the module's server settings, enter your server's name, the vehicle ID, and the password. The module connects to port 6867 (plain) or 6870 (TLS). The menu names depend on the module firmware.

To see the password later, open the vehicle and use the **Settings** tab, then **Show password**. The vehicle's owner and any admin can do this, and each look is logged.

To change it, use **Set password** (your own) or **Regenerate** (a random one) on the same tab. **Set password** asks you to sign in again. Both close the module's session, so enter the new password in the module.

## The demo car

With `[democar] enabled = true` the server runs a fake car, `DEMO`, owned by a user called `demo`. That user cannot sign in. By default only `demo` and admins can see the car. Set `public = true` to let any signed-in user see it (they cannot send it commands). Set `enabled = false` to turn it off.

## Trying it on macOS

There is no service unit on macOS. Follow the quick start in [README.md](README.md). Run `./ovms-server-x` from the unpacked folder, and press Ctrl-C to stop it.
