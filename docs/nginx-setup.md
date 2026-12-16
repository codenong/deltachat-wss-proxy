# Self-hosted bridge with nginx (no Cloudflare)

```
Delta Chat --socks5--> wsbridge (127.0.0.1, your device) --wss--> nginx (TLS, your domain)
                                                                     |  plain HTTP on 127.0.0.1
                                                                wsbridge-server --TCP--> mail relay
        \______ TLS between Delta Chat and the relay is end-to-end; nginx and the bridge see only encrypted bytes ______/
```

nginx can proxy WebSocket connections but cannot turn them into plain TCP, so a small program does that:
`wsbridge-server` (a few hundred lines of Rust, in `server/`). It speaks the same protocol as the Cloudflare Worker,
so the `wsbridge` apps and the Linux program work with it unchanged. nginx provides TLS, your domain, and an
ordinary website on every other path.

## 1. What you need

- A server (VPS) with a public IP, and a domain name whose A/AAAA record points to it.
- nginx and a TLS certificate (Let's Encrypt is fine). Ports 80 and 443 open.
- The `wsbridge-server` binary (section 2).

Trade-off compared with Cloudflare: the server's IP is visible to a network observer, so a blocker can block the IP
the way it can block a relay's IP. What you gain is control: no third-party terms about proxying, you can change the
domain or the IP, and you can put any CDN that passes WebSockets in front of it.

## 2. Install the bridge

Download `wsbridge-server-linux-x64` from the CI artifacts (needs glibc 2.34 or newer: Ubuntu 22.04+, Debian 12+), or build it:

```
cargo build --release -p wsbridge-server
sudo install -m 755 target/release/wsbridge-server /usr/local/bin/wsbridge-server
```

Choose what it may reach. It refuses to start without a rule:

```
# a public relay
wsbridge-server --allow-hosts nine.testrun.org --listen 127.0.0.1:8080

# your own relay on the same machine (the name is mapped to the loopback address)
wsbridge-server --map chat.example.org=127.0.0.1 --listen 127.0.0.1:8080

# several names, wildcards, a token
wsbridge-server --allow-hosts nine.testrun.org,*.example.org --token SECRET --listen 127.0.0.1:8080
```

| Option | Meaning |
|---|---|
| `--allow-hosts LIST` | Names it may connect to: exact names, `*.suffix`, or `*`. Names matched only by a wildcard are never connected to private, loopback or link-local addresses. |
| `--map NAME=ADDR` | Connect to `ADDR` when a client asks for `NAME`; the name is allowed automatically and may point at this machine. |
| `--allow-any` | Same as `--allow-hosts '*'`. This makes it a general relay for the mail ports: use only on a server you do not mind being abused. |
| `--ports LIST` | Destination ports, default `143,443,465,587,993`. Drop `443` once your relays are added. |
| `--listen ADDR:PORT` | Where nginx connects, default `127.0.0.1:8080`. Keep it on loopback: this port has no TLS. |
| `--token TOKEN` | Clients must send `k=<TOKEN>` (`--token` in `wsbridge`). |
| `--path PATH` | Endpoint path, default `/ws`. |
| `--max-conns N` | Tunnels open at once, default 256. |
| `-v` | Log `open`/`close` lines (host and port only, no client addresses) to stderr. |

Run it as a service: `docs/wsbridge-server.service` is a systemd unit with hardening options (not tested in the build
sandbox). Copy it to `/etc/systemd/system/`, edit the `ExecStart` line, then `sudo systemctl enable --now wsbridge-server`.
Logs: `journalctl -u wsbridge-server` (start with `-v` while testing).

## 3. nginx and the certificate

1. Put a real page into `/var/www/bridge/index.html`; every path except `/ws` serves it.
2. Install `docs/nginx-wsbridge.conf` as `/etc/nginx/conf.d/wsbridge.conf` and replace `bridge.example.org`.
3. Get the certificate first, because the 443 block refers to it. Use only the port-80 block for now (comment out the
   443 block), reload nginx, then:

   ```
   sudo mkdir -p /var/www/letsencrypt
   sudo certbot certonly --webroot -w /var/www/letsencrypt -d bridge.example.org
   ```

   Enable the 443 block, check and reload: `sudo nginx -t && sudo systemctl reload nginx`.
   (Standard certbot procedure; it was not run in the build sandbox.)

What the important directives do:

| Directive | Why |
|---|---|
| `proxy_http_version 1.1` + the two `proxy_set_header` lines | Without them the upgrade headers are dropped and the bridge answers 404. |
| `proxy_buffering off`, `proxy_request_buffering off` | Bytes must flow immediately in both directions. |
| `proxy_read_timeout 3600s` | nginx's default is 60 s. Clients ping every 25 s, so the default would also work (tested), this is a safety margin. |
| `access_log off` | The query string contains the target host and the token; the default access log would store it. |
| `limit_conn` | At most 20 tunnels per client address. |
| `location = /ws` | Exact match; everything else is the ordinary site. |

Several names or servers on one machine: add one `server` block per name; nginx chooses by the TLS server name.

## 4. Test

```
# the site looks normal
curl -s https://bridge.example.org/ | head -c 100
# /ws without an upgrade looks like a missing page
curl -s -o /dev/null -w '%{http_code}\n' https://bridge.example.org/ws          # 404
# a real upgrade (must be HTTP/1.1)
curl -si --http1.1 --max-time 3 -o /tmp/out.txt \
  -H 'Connection: Upgrade' -H 'Upgrade: websocket' \
  -H 'Sec-WebSocket-Version: 13' -H 'Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==' \
  'https://bridge.example.org/ws?p=993&h=nine.testrun.org'; head -1 /tmp/out.txt   # 101
```

Then on your device:

```
./wsbridge-linux-x64 --url wss://bridge.example.org/ws --port 1080 -v
curl -v --socks5-hostname 127.0.0.1:1080 --max-time 10 imaps://nine.testrun.org/
```

and add `socks5://127.0.0.1:1080` in Delta Chat. In the apps, enter `wss://bridge.example.org/ws` as the URL.

## 5. Troubleshooting

| What you see | Meaning |
|---|---|
| `bridge refused the upgrade: ... 404` | The bridge refused the request. Start `wsbridge-server -v`: it logs the reason (`host ... not allowed`, `port ... not allowed`, `token mismatch`, `not a WebSocket upgrade`). |
| `... 404` and nothing in the bridge log | The request never reached it: wrong server block, wrong `location`, or the backend is not running (nginx would say 502 then). |
| `... 502 Bad Gateway` with an HTML page | nginx cannot reach `127.0.0.1:8080`: the service is down or listens elsewhere. |
| `... 502 Bad Gateway` with an empty body | The bridge could not connect to the target (name does not resolve, port closed, firewall); the log says why. |
| `... 503` | `--max-conns` reached. |
| `... 504` / connections dropping | A proxy or firewall timeout between the client and nginx; check `proxy_read_timeout` and any CDN in front. |
| Delta Chat: "connection not allowed by ruleset" | Raised by the local `wsbridge`: the port is not in its `--ports`. |

## 6. Customizing

- **Tighter rules.** List only your relays in `--allow-hosts`; add a new relay's name before you add the relay in Delta
  Chat (Delta Chat contacts its HTTPS port, so keep `443` until then). Add `--token`, change it to lock old clients out.
- **A different path.** `--path /xyz` plus `location = /xyz` in nginx plus the client URL. A path is not a secret.
- **Your own relay on the same server.** `--map chat.example.org=127.0.0.1`; the relay keeps its own name for
  Delta Chat and for certificates.
- **Several domains.** Point more names at the same server (one `server` block and certificate each). If one name is
  blocked, switch the URL in the clients to another; the bridge does not change.
- **A CDN in front.** Any CDN that supports WebSockets works; point it at nginx. Cloudflare in this role is the
  same service the Worker guide describes, with the same terms of service.
- **Stricter limits.** `limit_req` zones, a firewall that allows only 80/443, `MemoryMax` in the unit. Behind nginx the
  bridge never sees client addresses; nginx knows them but does not log `/ws` with the configuration above.
- **Other implementations.** The protocol is documented in `docs/cloudflare-setup.md`, section 8.

## 7. Update or remove

Update: replace the binary and `sudo systemctl restart wsbridge-server`. Remove: `systemctl disable --now wsbridge-server`,
delete the unit, the binary and the nginx file, reload nginx.
