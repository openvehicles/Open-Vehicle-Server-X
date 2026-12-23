# Behind a reverse proxy

You do not need a proxy. The server speaks TLS itself. Use one if you already run nginx or Caddy on this host for other sites and want one front door on port 443.

Keep it simple: proxy only the HTTP part (web UI, API, WebSockets). Let car modules and MQTT clients connect straight to the server on 6867, 6870, 1883 and 8883. The last section covers proxying those too.

## How the server learns the real client address

- The server trusts a forwarded address only from a peer listed in `server.trusted_proxies`. A peer that is not listed is taken at its socket address.
- For HTTP the server reads `X-Forwarded-For`. It walks the list from the right and takes the first address that is not itself a trusted proxy. So a client cannot fake its address by sending its own header.
- The per-address connection limits and the login limits then apply to the real client, not to the proxy.

## HTTP behind nginx

1. Move the server's HTTP listeners to the loopback address, so nobody can skip the proxy. In `/etc/ovms-server-x/ovms-server-x.toml`:

   ```toml
   [server]
   trusted_proxies = ["127.0.0.1/32"]

   [http]
   listen = "127.0.0.1:6868"
   tls_listen = "127.0.0.1:6869"
   public_url = "https://ovms.example.org"
   redirect_to_https = false
   ```

   Changing a listen address needs a restart: `sudo systemctl restart ovms-server-x`. A reload refuses it.

2. Add a site to nginx. This one passes TLS on to the server's HTTPS listener, so the server still sees a TLS connection and marks its session cookie `Secure`:

   ```nginx
   map $http_upgrade $connection_upgrade {
     default upgrade;
     ''      close;
   }

   server {
     listen 443 ssl;
     server_name ovms.example.org;
     ssl_certificate     /etc/letsencrypt/live/ovms.example.org/fullchain.pem;
     ssl_certificate_key /etc/letsencrypt/live/ovms.example.org/privkey.pem;

     location / {
       proxy_pass https://127.0.0.1:6869;
       proxy_ssl_verify off;
       proxy_http_version 1.1;
       proxy_set_header Host $host;
       proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
       proxy_set_header Upgrade $http_upgrade;
       proxy_set_header Connection $connection_upgrade;
       proxy_read_timeout 3600s;
     }
   }
   ```

   Put the `map` block at the top level of the `http { }` section (a file in `conf.d/` is fine). `proxy_ssl_verify off` is acceptable here because the connection never leaves this machine.

3. Test the config and reload nginx:

   ```sh
   sudo nginx -t && sudo systemctl reload nginx
   ```

4. Open `https://ovms.example.org/`. You should see the sign-in page. Sign in, and open a vehicle. The page should show live values without a "connection lost" message.

### Why each line matters

| Line | Why |
| :-- | :-- |
| `proxy_set_header Host $host;` | nginx would otherwise send `127.0.0.1:6869` as the host. |
| `X-Forwarded-For` | Gives the server the real client address. |
| `Upgrade` and `Connection` | Needed for the WebSocket upgrades on `/api/v2/ws` and `/mqtt`. |
| `proxy_http_version 1.1` | WebSocket upgrades do not work over HTTP/1.0. |
| `proxy_read_timeout 3600s` | The default is 60 seconds. An idle WebSocket would be cut. |
| `public_url` in the server config | The server checks the browser's `Origin` header on WebSockets and state-changing requests. It compares it with `public_url`, or, if that is empty, with the scheme of the listener and the `Host` header it receives. Set `public_url` to the public address. You need it anyway for password-reset links, and it keeps the check right if the proxy ever talks plain HTTP. |

If you would rather talk plain HTTP to the server, point `proxy_pass` at `http://127.0.0.1:6868` and drop `proxy_ssl_verify off`. The server then sees no TLS, so the session cookie loses its `Secure` flag, and the HSTS header is not sent. Prefer the HTTPS form above.

Do not set `redirect_to_https = true` when the proxy talks to a plain listener. It would redirect every request, forever.

## HTTP behind Caddy

Caddy gets its own certificate, sets `X-Forwarded-For`, passes the `Host` header, and handles WebSocket upgrades without extra lines. Use the same server config as for nginx (step 1). Then this `Caddyfile`:

```caddy
ovms.example.org {
  reverse_proxy https://127.0.0.1:6869 {
    transport http {
      tls_insecure_skip_verify
    }
  }
}
```

Reload it with `sudo systemctl reload caddy`.

## PROXY protocol for MP and MQTT (optional)

The MP and MQTT listeners accept PROXY protocol version 1 and 2. They read the header only from a peer in `server.trusted_proxies`. A trusted peer that sends no header is accepted at its own address. HTTP listeners do not read PROXY protocol.

The server reads the PROXY header before it starts TLS. So a proxy that only passes the bytes through (a TCP proxy) works on the TLS ports too, and the server keeps its own certificate.

You turn it on by putting the proxy's address in `trusted_proxies` and telling the proxy to send the header. There is no other switch.

nginx needs its `stream` module (on Debian and Ubuntu, the `libnginx-mod-stream` package). First move the server's four listeners to loopback ports:

```toml
[v2]
listen = "127.0.0.1:16867"
tls_listen = "127.0.0.1:16870"

[mqtt]
listen = "127.0.0.1:11883"
tls_listen = "127.0.0.1:18883"
```

Then, at the top level of `nginx.conf` (outside `http { }`):

```nginx
stream {
  server { listen 6867; proxy_pass 127.0.0.1:16867; proxy_protocol on; }
  server { listen 6870; proxy_pass 127.0.0.1:16870; proxy_protocol on; }
  server { listen 1883; proxy_pass 127.0.0.1:11883; proxy_protocol on; }
  server { listen 8883; proxy_pass 127.0.0.1:18883; proxy_protocol on; }
}
```

Restart the server, reload nginx, and connect a module. In the log, the connection line should show the module's real address (`#12@203.0.113.9:51122/mp-c`), not `127.0.0.1`.

Caddy does not do this without a plugin. Use nginx or HAProxy for it.

Two things to know:

- **fail2ban stops working for these ports.** The jail in `packaging/fail2ban/jail.d` watches all six default ports (MP, MQTT, HTTP and HTTPS), and the filter matches MP, MQTT, HTTP and WS authentication failures. The ban acts on the real address, but the connection now arrives from nginx. The firewall rule on the real address does not see it. Use the proxy's own deny rules, or skip the proxy for MP and MQTT.
- A trusted peer can claim any client address. List only your proxy, and keep the server's own listeners on `127.0.0.1`.
