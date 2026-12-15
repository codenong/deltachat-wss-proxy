# Cloudflare setup

This guide deploys the WsBridge Worker (`worker/_worker.js`) on Cloudflare and connects the local
`wsbridge` program to it.

```
Delta Chat --socks5--> wsbridge (127.0.0.1, your device) --wss--> Cloudflare Worker --TCP--> mail relay
        \______ TLS between Delta Chat and the relay is end-to-end; the Worker sees only encrypted bytes ______/
```

## 0. Read this first

**Terms of service.** Cloudflare's Self-Serve Subscription Agreement (section 2.2.1, item (j), as read in
December 2026) does not allow using the services to operate a VPN or a similar proxy service. A Worker that
relays TCP connections for a client is close to that. Use this for yourself and a few people you know, keep the
allow list tight (section 7), never run it as an open service, and accept that Cloudflare may suspend the
account or project. Read the current terms yourself before you deploy.

**Limits that matter (Workers Free plan, checked in December 2026; they can change).**

| Topic | Limit | What it means here |
|---|---|---|
| Requests | 100,000 per day, shared by Pages Functions and Workers, resets 00:00 UTC | A WebSocket counts once (the upgrade). Messages inside it are free. Every IMAP, SMTP or HTTPS connection that Delta Chat opens is one request. Over the limit: Cloudflare error 1027. |
| CPU time | 10 ms per invocation; waiting for the network does not count | A relay only copies bytes, so it should use little CPU, but I have not measured a long IMAP session on the free plan. If you see error 1102 ("Worker exceeded resource limits"), the paid plan raises the limit. |
| Duration | No hard limit while the client stays connected | Cloudflare updates its runtime regularly and gives running connections up to 20 minutes. Connections can drop; Delta Chat reconnects through `wsbridge`. |
| `connect()` | No port 25, no Cloudflare IP ranges, no localhost or private addresses | The mail server must not be proxied by Cloudflare (no orange cloud). Use a grey-cloud name or an IP. |
| Variables | 64 per Worker, 5 KB each | The `RELAYS` JSON has to fit into 5 KB. |

`pages.dev` and `workers.dev` addresses are blocked or slow in some countries. Use your own domain (section 4)
if the default address does not work for you.

## 1. Prepare the folder

```
mkdir bridge
cp worker/_worker.js bridge/        # the file must sit directly in the folder, not in a subfolder
```

## 2. Deploy

### Option A: Pages with wrangler (the route used while developing this)

```
npx wrangler login
npx wrangler pages project create wsbridge --production-branch main
npx wrangler pages deploy ./bridge --project-name wsbridge --branch main
```

`--branch main` matters: a deployment from another branch becomes a *preview* and is not served on
`wsbridge.pages.dev`. Open the project in the dashboard (Workers & Pages) to see the address.

### Option B: Pages in the dashboard

Workers & Pages -> Create -> Pages -> Direct Upload (upload assets). Give the project a name, upload the
`bridge` folder, deploy. Menu names change from time to time; the folder must contain `_worker.js` at its top level
(Pages calls this "advanced mode").

### Option C: a plain Worker (no Pages)

Create `wrangler.toml` next to `_worker.js`:

```
name = "wsbridge"
main = "_worker.js"
compatibility_date = "2026-12-01"
```

then `npx wrangler deploy`. The file is the same; this route has only been tested in the local `workerd` runtime.

The Worker sets the WebSocket binary type itself, so any compatibility date works.

## 3. Variables (all optional)

With no variables the Worker relays to the host the client asks for (`h=`), on ports 993, 465, 587, 143 and 443.

| Variable | Effect |
|---|---|
| `ALLOWED_HOSTS` | Comma list of names the relay may reach, e.g. `nine.testrun.org,*.example.org`. **Recommended.** |
| `ALLOWED_PORTS` | Default `993,465,587,143,443`. Remove `443` if you do not need it (Delta Chat contacts a relay's HTTPS port when adding it). |
| `TOKEN` | If set, clients must send `k=<TOKEN>` (`--token` in `wsbridge`). |
| `RELAYS` | If set, clients must send `relay=<id>` from these ranges (`--relay`). See section 7. |
| `TARGET_HOST` | Legacy: always connect there and ignore `h`. |
| `DEBUG` | `1` = refusals return `400` with a reason. Use only while testing. |

Set them in the dashboard: project -> Settings -> Variables and Secrets -> **Production**. Secrets can also be set
with `npx wrangler pages secret put TOKEN --project-name wsbridge`.

**Variables only apply to the next deployment.** After changing them, run the deploy command again.

## 4. Custom domain (recommended)

Project -> Custom domains -> Set up a custom domain. This is easiest when the domain's DNS is already on Cloudflare;
a subdomain can usually also be pointed at the project with a CNAME from another DNS provider (the dashboard
tells you what it needs). When the domain is active, use `wss://bridge.example.org/ws`.

Do not confuse this with your mail relay's DNS: the relay's own name must stay **grey cloud** (DNS only).

## 5. Test

1. The Worker hides itself from ordinary requests (without `DEBUG`):

   ```
   curl -s -o /dev/null -w '%{http_code}\n' https://bridge.example.org/ws       # 404
   curl -s -o /dev/null -w '%{http_code}\n' https://bridge.example.org/         # 404
   ```

2. A WebSocket upgrade must use HTTP/1.1 (`--http1.1`):

   ```
   curl -si --http1.1 --max-time 3 -o /tmp/out.txt \
     -H 'Connection: Upgrade' -H 'Upgrade: websocket' \
     -H 'Sec-WebSocket-Version: 13' -H 'Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==' \
     'https://bridge.example.org/ws?p=993&h=nine.testrun.org'; head -1 /tmp/out.txt
   ```

   `HTTP/1.1 101 Switching Protocols` = the Worker reached the mail server. `502` = it could not connect.
   `404` = refused (turn `DEBUG` on to see why).

3. Run the local program and check the whole path:

   ```
   ./wsbridge-linux-x64 --url wss://bridge.example.org/ws --port 1080 -v
   curl -v --socks5-hostname 127.0.0.1:1080 --max-time 10 imaps://nine.testrun.org/
   ```

   You should see a TLS handshake and the server greeting; the login failing afterwards is fine.

4. In Delta Chat add the proxy `socks5://127.0.0.1:1080` (Settings -> Advanced -> Proxy).

## 6. Troubleshooting

| What you see | Meaning |
|---|---|
| `bridge refused the upgrade: ... 404` | Refused by the Worker, or `_worker.js` is not deployed (a plain 404 page). Check that the file is at the top of the folder, that you deployed to production, and turn `DEBUG` on. |
| `... 400 ... worker: token mismatch` | `TOKEN` is set in Cloudflare; remove it or pass `--token`. |
| `... worker: no relay id` / `unknown id` / `id revoked` | `RELAYS` is set; remove it, or pass a valid `--relay`. |
| `... worker: host not allowed` | The name is not in `ALLOWED_HOSTS`. |
| `... worker: port not allowed` | The port is not in `ALLOWED_PORTS`. |
| `... 502 bad gateway` | The Worker could not connect: the name does not resolve, the port is closed, the target is behind Cloudflare's proxy, or it is a blocked address (port 25, localhost, private). |
| Delta Chat: "connection not allowed by ruleset" | Raised by the local `wsbridge`: the port is not in `--ports`. |
| Cloudflare error 1027 | Daily request limit of the free plan reached. |
| Cloudflare error 1102 | CPU or memory limit; consider the paid plan. |
| Changing a variable had no effect | Redeploy; check that you edited *Production*. |

## 7. Customizing

**Restrict who and what.**
- `ALLOWED_HOSTS=your-relay.example.org` limits the Worker to your own server. Add every relay of your Delta Chat
  profile (a profile can have several), plus a new relay's name before you add it. Entries are exact names or `*.suffix`.
- Drop `443` from `ALLOWED_PORTS` once the relays are added.
- `TOKEN`: one shared secret; change it to lock out old clients immediately.

**Per-user ids that can be revoked.** Set `RELAYS` (ids are `"0x..."` strings, first matching range wins) and give each
person a long random single id (`openssl rand -hex 4`). Ranges such as `0x1000`-`0x1fff` can be guessed, so use them
only together with `TOKEN`.

```
{"ranges":[
  {"from":"0x0a6a9788","to":"0x0a6a9788","hosts":["nine.testrun.org"]},
  {"from":"0x5c1de4b7","to":"0x5c1de4b7","hosts":{"chat.example.org":"203.0.113.5"}}
],"revoked":[]}
```

`hosts` as a list: these names are allowed and the Worker connects to the name. As an object: allowed name -> address
to connect to (for example an IP, so the relay's name is not looked up by the Worker). `"host"` always connects to
one address and ignores `h`. A leaked id is removed by deleting its line or adding it to `revoked`.

**Run it for your own relay.** If you operate the relay, keep its name grey cloud, keep 993/465/587 reachable from
Cloudflare, and map the name to the server IP with `hosts`. Port 25 stays direct (other mail servers connect to your
relay without Cloudflare).

**Limit abuse and cost.** Put a WAF rate-limiting rule on your custom domain (Security -> WAF) and, on a paid plan,
configure a Workers spending limit. Watch usage under Workers & Pages -> project -> Metrics.

**Change the path.** `/ws` is only a path; replace it in the `/ws` patterns in `_worker.js` and in the client URL if you
prefer another one. It is not a secret: use `TOKEN` or ids for that.

**Do not use Cloudflare at all.** The Worker is a small program; the protocol below is simple enough to implement on
a server of your own (behind nginx, or any CDN that passes WebSockets). The same `wsbridge` clients work with it.

**Client side** (`wsbridge`): `--sni HOST` forces the hostname sent as `h=`, `--ports` changes the allowed destination
ports, `--buffer` the buffer size, the Linux build has `--listen ADDR`. The Android and iOS apps use fixed
`127.0.0.1`.

## 8. Protocol

```
GET /ws?p=<port>&h=<hostname>[&k=<token>][&relay=<id>] HTTP/1.1      (Upgrade: websocket, RFC 6455)
101 Switching Protocols
```

- Binary messages in both directions carry the byte stream; the server opens TCP to `h:p` and copies both ways.
- A text message `ping` from the client is answered with a text message `pong` and is not forwarded. Clients send it about
  every 25 seconds.
- Closing one side closes the other. Anything other than `101` is a refusal.
- Client messages are masked, as RFC 6455 requires; the Worker sends at most 64 KiB per message.

## 9. Update or remove

Update: copy the new `_worker.js` into the folder and run the deploy command again. Remove: delete the Pages project in
the dashboard (or `npx wrangler pages project delete wsbridge`).
