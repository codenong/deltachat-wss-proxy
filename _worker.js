// Cloudflare Pages (advanced mode) / Workers: WebSocket -> raw TCP bridge.
//
// Client connects to
//   wss://<your-domain>/ws?relay=<id>&k=<TOKEN>&p=<PORT>&h=<HOST>
//   (also accepted: /ws/<id>?k=...&p=...&h=...)
//
//   relay  hex id (e.g. 0x1024). Selects an entry of RELAYS. Ids can be handed out
//          per user and revoked one by one.
//   p      target port, must be in ALLOWED_PORTS
//   h      hostname the client wants to reach (what Delta Chat sends in its SOCKS5
//          request, or the SNI the user configured in the local bridge)
//
// TLS stays end-to-end between the client and the mail server; this Worker only
// sees encrypted bytes. TARGET_HOST is not needed: the destination is h, checked
// against the allow list of the id's range.
//
// Variables (Pages -> Settings -> Variables and Secrets -> Production):
//   TOKEN          (secret, required)  shared secret
//   RELAYS         (text, JSON)        id ranges, see below
//   ALLOWED_PORTS  (optional)          default "993,465,587,143"
//   DEBUG          (optional)          "1" = return the rejection reason (400)
//
// RELAYS example (ids are "0x..." strings; the first matching range wins):
//   {
//     "ranges": [
//       { "from": "0x1000", "to": "0x1fff", "hosts": ["nine.testrun.org"] },
//       { "from": "0x2000", "to": "0x20ff",
//         "hosts": { "chat.example.org": "203.0.113.5", "nine.testrun.org": "nine.testrun.org" } },
//       { "from": "0x3000", "to": "0x30ff", "host": "203.0.113.9" }
//     ],
//     "revoked": ["0x1337", "0x2042"]
//   }
//   "hosts" as a list: these names are allowed and the Worker connects to the name itself.
//   "hosts" as an object: allowed name -> address to connect to (an IP, for example).
//   "hosts": ["*"] allows any name (anyone with the token can then reach any server).
//   "host": always connect there, h is ignored.
//   Connect targets must NOT be proxied by Cloudflare (use an IP or a grey-cloud name).
//
// Keepalive: the client sends the text message "ping" about every 25 s and the
// Worker answers "pong". Text messages are never forwarded to the target.

import { connect } from 'cloudflare:sockets';

const ID_RE = /^(?:0x)?([0-9a-f]{1,8})$/i;
const NAME_RE = /^[a-z0-9]([a-z0-9.-]{0,251}[a-z0-9])?$|^[0-9a-f:]+$/i;

function safeEqual(a, b) {
  if (typeof a !== 'string' || typeof b !== 'string' || a.length !== b.length) return false;
  let r = 0;
  for (let i = 0; i < a.length; i++) r |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return r === 0;
}

// "hosts" may be a list (name -> same name) or an object (name -> address).
function normalizeHosts(h) {
  if (Array.isArray(h)) return Object.fromEntries(h.map((n) => [String(n).toLowerCase(), String(n)]));
  if (h && typeof h === 'object') {
    return Object.fromEntries(Object.entries(h).map(([k, v]) => [k.toLowerCase(), String(v)]));
  }
  return null;
}

let cache = { raw: undefined, cfg: null };
function loadRelays(env) {
  if (cache.raw === env.RELAYS) return cache.cfg;
  let cfg = null;
  try {
    const j = JSON.parse(env.RELAYS);
    cfg = {
      ranges: (j.ranges || []).map((r) => ({
        from: Number(r.from),
        to: Number(r.to === undefined ? r.from : r.to),
        host: r.host ? String(r.host) : '',
        hosts: normalizeHosts(r.hosts),
      })),
      revoked: new Set((j.revoked || []).map(Number)),
    };
    const bad = cfg.ranges.some(
      (r) => !Number.isFinite(r.from) || !Number.isFinite(r.to) || r.from > r.to || (!r.host && !r.hosts));
    if (bad || [...cfg.revoked].some((n) => !Number.isFinite(n))) cfg = null;
  } catch (_) {
    cfg = null;
  }
  cache = { raw: env.RELAYS, cfg };
  return cfg;
}

export default {
  async fetch(request, env) {
    // Anything that is not a valid tunnel request looks like an ordinary site.
    const fallback = () =>
      env.ASSETS ? env.ASSETS.fetch(request) : new Response('Not found', { status: 404 });
    const reject = (why) =>
      env.DEBUG === '1' ? new Response('worker: ' + why, { status: 400 }) : fallback();

    const url = new URL(request.url);
    if ((request.headers.get('Upgrade') || '').toLowerCase() !== 'websocket')
      return reject('not a websocket upgrade');
    if (!env.TOKEN) return reject('TOKEN variable is not set');
    if (!safeEqual(url.searchParams.get('k'), env.TOKEN)) return reject('token mismatch');

    let hostname;
    if (env.RELAYS) {
      const cfg = loadRelays(env);
      if (!cfg) return reject('RELAYS is not valid (JSON, ids as "0x..." strings)');
      const m = url.pathname.match(/^\/ws(?:\/([^/]+))?$/);
      if (!m) return reject('path is not /ws or /ws/<id>');
      const rawId = m[1] || url.searchParams.get('relay');
      if (!rawId) return reject('no relay id (use ?relay=<id> or /ws/<id>)');
      const mm = ID_RE.exec(rawId);
      if (!mm) return reject('id is not hex');
      const id = parseInt(mm[1], 16);
      if (cfg.revoked.has(id)) return reject('id revoked');
      const r = cfg.ranges.find((x) => id >= x.from && id <= x.to);
      if (!r) return reject('unknown id');
      if (r.hosts) {
        const wanted = String(url.searchParams.get('h') || '').toLowerCase();
        if (!NAME_RE.test(wanted)) return reject('h is missing or not a hostname');
        if (Object.prototype.hasOwnProperty.call(r.hosts, wanted)) hostname = r.hosts[wanted];
        else if (Object.prototype.hasOwnProperty.call(r.hosts, '*')) hostname = wanted;
        else return reject('host not allowed for this id');
      } else {
        hostname = r.host;
      }
    } else {
      if (url.pathname !== '/ws') return reject('path is not /ws');
      if (!env.TARGET_HOST) return reject('neither RELAYS nor TARGET_HOST is set');
      hostname = env.TARGET_HOST;
    }

    const allowed = (env.ALLOWED_PORTS || '993,465,587,143')
      .split(',').map((s) => Number(s.trim()));
    const port = Number(url.searchParams.get('p'));
    if (!allowed.includes(port)) return reject('port not allowed');

    let sock;
    try {
      sock = connect({ hostname, port });
      await sock.opened;
    } catch (e) {
      return new Response('bad gateway', { status: 502 });
    }

    const [client, server] = Object.values(new WebSocketPair());
    server.accept();
    // Newer compatibility dates default to Blob; we need ArrayBuffer (synchronous).
    server.binaryType = 'arraybuffer';

    const writer = sock.writable.getWriter();
    let closed = false;
    const shutdown = () => {
      if (closed) return;
      closed = true;
      try { server.close(1000, 'done'); } catch (_) {}
      try { sock.close().catch(() => {}); } catch (_) {}
    };

    server.addEventListener('message', (ev) => {
      const d = ev.data;
      if (typeof d === 'string') {
        if (d === 'ping') { try { server.send('pong'); } catch (_) {} }
        return;
      }
      let buf = null;
      if (d instanceof ArrayBuffer) buf = new Uint8Array(d);
      else if (ArrayBuffer.isView(d)) buf = new Uint8Array(d.buffer, d.byteOffset, d.byteLength);
      if (!buf) { shutdown(); return; }
      writer.write(buf).catch(shutdown);
    });
    server.addEventListener('close', shutdown);
    server.addEventListener('error', shutdown);

    (async () => {
      const reader = sock.readable.getReader();
      try {
        for (;;) {
          const { value, done } = await reader.read();
          if (done) break;
          for (let o = 0; o < value.length; o += 65536) {
            server.send(value.subarray(o, o + 65536));
          }
        }
      } catch (_) {}
      shutdown();
    })();

    return new Response(null, { status: 101, webSocket: client });
  },
};
