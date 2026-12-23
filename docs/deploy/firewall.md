# Firewall

## Ports

| Port | Transport | What | Open it? |
| :-- | :-- | :-- | :-- |
| 6870 | TLS | MP (car modules, apps) | Yes. |
| 6869 | HTTPS | Web UI, HTTP APIs, `/api/v2/ws`, `/mqtt` | Yes, unless a proxy answers on 443. With Apache in front it is Apache's port: open on openvehicles.com (SPEC 27.5), closed in a simple setup. |
| 8883 | TLS | MQTT | Only if you use MQTT clients. |
| 6867 | TCP | MP, plain | Only for modules that cannot do TLS. |
| 6868 | HTTP | The same as 6869, plain | Only if you need plain HTTP. Better: set `http.redirect_to_https = true`. |
| 1883 | TCP | MQTT, plain | Only for MQTT clients that cannot do TLS. |
| 80 | HTTP | certbot, while it runs | Only during certificate issue. |
| 443 | HTTPS | Your reverse proxy | Only if you use one. |

These are the defaults. You can move any listener in the config. An empty address closes it.

Behind a reverse proxy, open 443 and the MP and MQTT ports you use. Bind the server's own `http.listen` to `127.0.0.1:6868` and close `http.tls_listen` (see [reverse-proxy.md](reverse-proxy.md)). The server's own HTTP ports are then never public.

The public ports 6868 and 6869 are a separate matter. In a simple setup keep them closed. On openvehicles.com they stay open indefinitely, answered by Apache for old clients (SPEC 27.5). Apache owns them there: its `Listen` lines for 6868 name the public addresses, because a wildcard would clash with the server on `127.0.0.1:6868`. See [apache.md](apache.md), "openvehicles.com".

**Outgoing traffic.** The ufw example below allows all outgoing traffic. If you filter egress, the server needs these: SMTP to `mail.smtp_host` (mail is on only when it is set), HTTPS to the push services you use, and, when `[forum] gravatar = true` (the default in a build with the forum), HTTPS (443) to `gravatar.com`. The server fetches avatars itself (`https://gravatar.com/avatar/<hash>?d=404&s=96`) and the reader's browser never contacts Gravatar. With `gravatar = false`, or with `gravatar.com` blocked, the forum shows no avatars (initials only) and nothing else breaks. A blocked or failing Gravatar answers `404` for the avatar and is not cached, so the server tries again on the next request (SPEC 26.12, D15).

Plain ports carry passwords and data in the clear. Open one only for a device that needs it, and close the matching port in the config when you can (`listen = ""`).

### Example with ufw

```sh
sudo ufw default deny incoming
sudo ufw default allow outgoing
sudo ufw allow OpenSSH
sudo ufw allow 6870/tcp
sudo ufw allow 6869/tcp
sudo ufw allow 8883/tcp
sudo ufw enable
sudo ufw status verbose
```

Add `6867/tcp`, `6868/tcp` or `1883/tcp` only if you need them. The `allow OpenSSH` line comes before `enable`, so you do not lock yourself out. Change it if SSH listens on another port.

## Limits in the server

The server also limits connections and requests itself. These are the defaults. All are `[limits]` keys and reload. The limits count the real client address (after the PROXY header or `X-Forwarded-For` from a trusted proxy). A proxy in `trusted_proxies` is not counted against the per-address caps itself.

| What | Default | Key |
| :-- | :-- | :-- |
| Open connections, MP | 12000 | `mp_connections` |
| Open connections, MQTT (including `/mqtt`) | 12000 | `mqtt_connections` |
| Open connections, HTTP | 1500 | `http_connections` |
| Open WebSockets on `/api/v2/ws` | 3000 | `ws_connections` |
| Connections of one account, per protocol | 32 (a new one over the cap is refused: MP `MP-S 1 busy`, MQTT a refusal CONNACK) | `connections_per_account` |
| Connections at once from one address | 64 | `per_address_connections` |
| New connections per second from one address | 20 | `per_address_per_second` |
| Connections not yet signed in, per listener | 512 | `pre_auth_per_listener` |
| Logins | 10 per minute per address | `login_per_minute` |
| Failed logins for one account from one address | 5 per minute, then slower and slower (never locked) | `login_failures_per_minute` |
| Registrations | 5 per hour per address | `registration_per_hour` |
| Password reset requests | 5 per hour per account | `password_reset_per_hour` |
| TOTP codes | 5 per minute per account | `totp_per_minute` |
| Commands | 30 per minute per vehicle, and 30 per minute per user or key | `commands_per_minute_per_vehicle`, `commands_per_minute_per_principal` |
| HTTP v1 requests | 120 at first, 60 more per minute, at most 240, per address | `v1_rate_burst`, `v1_rate_per_minute`, `v1_rate_max` |

While a listener's pre-authentication pool is more than half full, the first MP line, the MQTT CONNECT and the HTTP request head must arrive within `mp_first_line_seconds_busy` (5 s) instead of the normal time (SPEC 30, D28); the WebSocket hello keeps its 10 s. A request over a rate limit gets HTTP `429` with `Retry-After`. A connection over a cap is closed at once. To exempt addresses from the per-address caps (for example your own office), list them in `limits.exempt_cidrs`.

A module or MQTT client that is slowed or refused because the server is busy gets "server unavailable", never "bad password". This is so the firmware does not give up for good.

IPv6 addresses are counted by their /64 prefix.
