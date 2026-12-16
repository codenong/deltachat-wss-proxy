//! WebSocket -> TCP bridge for `wsbridge` clients, meant to run behind nginx.
//!
//! Request: `GET /ws?p=<port>&h=<hostname>[&k=<token>]` with an upgrade to WebSocket.
//! After the `101` response, binary messages carry the byte stream in both directions;
//! the text message `ping` is answered with `pong` and never forwarded.
//! Everything that is not a valid, allowed request gets a plain `404`, so the endpoint
//! looks like any other missing page.

use std::collections::HashMap;
use std::io;
use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::{Buf, BytesMut};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{lookup_host, TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::time::{interval, timeout, Instant, MissedTickBehavior};

const OP_CONT: u8 = 0x0;
const OP_TEXT: u8 = 0x1;
const OP_BIN: u8 = 0x2;
const OP_CLOSE: u8 = 0x8;
const OP_PING: u8 = 0x9;
const OP_PONG: u8 = 0xA;

const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const MAX_HEADERS: usize = 8192;
const MAX_FRAME: usize = 1 << 20;
/// Clients send `ping` every ~25 s; a tunnel silent for this long is dead.
const DEAD_AFTER: Duration = Duration::from_secs(90);

#[derive(Clone, Debug)]
pub struct Config {
    /// Names the bridge may connect to: exact names, `*.suffix`, or `*` for anything.
    pub allow_hosts: Vec<String>,
    /// Name -> address to connect to (for example the relay's name -> `127.0.0.1`).
    /// Mapped names are always allowed.
    pub map: HashMap<String, String>,
    /// Destination ports that are accepted.
    pub ports: Vec<u16>,
    /// If not empty, clients must send `k=<token>`.
    pub token: String,
    /// Path of the endpoint.
    pub path: String,
    /// Open tunnels at the same time.
    pub max_conns: usize,
    pub verbose: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            allow_hosts: Vec::new(),
            map: HashMap::new(),
            ports: vec![143, 443, 465, 587, 993],
            token: String::new(),
            path: "/ws".into(),
            max_conns: 256,
            verbose: false,
        }
    }
}

enum Target {
    /// Listed by name or mapped by the operator: connect as configured.
    Explicit(String),
    /// Allowed only by a wildcard: private and loopback addresses are refused.
    Wildcard(String),
}

impl Config {
    fn check_host(&self, name: &str) -> Option<Target> {
        if let Some(addr) = self.map.get(name) {
            return Some(Target::Explicit(addr.clone()));
        }
        let mut wildcard = false;
        for entry in &self.allow_hosts {
            if entry == name {
                return Some(Target::Explicit(name.to_string()));
            }
            if entry == "*" || (entry.starts_with("*.") && name.ends_with(&entry[1..])) {
                wildcard = true;
            }
        }
        wildcard.then(|| Target::Wildcard(name.to_string()))
    }
}

fn log(cfg: &Config, msg: impl AsRef<str>) {
    if cfg.verbose {
        eprintln!("[wsbridge-server] {}", msg.as_ref());
    }
}

// ----------------------------------------------------------------- HTTP part

fn simple(status: &str) -> Vec<u8> {
    format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_bytes()
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// `Sec-WebSocket-Accept` for a client key (RFC 6455, section 4.2.2).
pub fn accept_key(key: &str) -> String {
    let digest = sha1_smol::Sha1::from(format!("{key}{GUID}")).digest().bytes();
    base64(&digest)
}

fn pct_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

fn query_params(q: &str) -> HashMap<String, String> {
    q.split('&')
        .filter_map(|kv| {
            let (k, v) = kv.split_once('=')?;
            Some((pct_decode(k)?, pct_decode(v)?))
        })
        .collect()
}

struct Request {
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
}

fn parse_request(head: &str) -> Option<Request> {
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    if first.next()? != "GET" {
        return None;
    }
    let target = first.next()?;
    if !first.next()?.starts_with("HTTP/1.") {
        return None;
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut headers = HashMap::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    Some(Request { path: path.to_string(), query: query_params(query), headers })
}

async fn read_head(c: &mut TcpStream) -> io::Result<Option<(String, BytesMut)>> {
    let mut buf = BytesMut::with_capacity(1024);
    loop {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = buf.split_to(p + 4);
            return Ok(Some((String::from_utf8_lossy(&head).into_owned(), buf)));
        }
        if buf.len() > MAX_HEADERS || c.read_buf(&mut buf).await? == 0 {
            return Ok(None);
        }
    }
}

fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 253
        && n.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'))
}

fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            let o = a.octets();
            !(a.is_loopback()
                || a.is_private()
                || a.is_link_local()
                || a.is_unspecified()
                || a.is_broadcast()
                || a.is_multicast()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xc0) == 64))
        }
        IpAddr::V6(a) => {
            let s = a.segments();
            !(a.is_loopback()
                || a.is_unspecified()
                || a.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00
                || (s[0] & 0xffc0) == 0xfe80
                || a.to_ipv4_mapped().is_some_and(|v4| !is_public(IpAddr::V4(v4))))
        }
    }
}

async fn connect_target(target: &Target, port: u16) -> io::Result<TcpStream> {
    let (name, strict) = match target {
        Target::Explicit(n) => (n.as_str(), false),
        Target::Wildcard(n) => (n.as_str(), true),
    };
    let mut last = io::Error::new(io::ErrorKind::NotFound, "no usable address");
    for addr in lookup_host((name, port)).await? {
        if strict && !is_public(addr.ip()) {
            last = io::Error::new(io::ErrorKind::PermissionDenied, "private address refused");
            continue;
        }
        match timeout(Duration::from_secs(10), TcpStream::connect(addr)).await {
            Ok(Ok(s)) => return Ok(s),
            Ok(Err(e)) => last = e,
            Err(_) => last = io::Error::new(io::ErrorKind::TimedOut, "connect timeout"),
        }
    }
    Err(last)
}

// ---------------------------------------------------------------- frame part

fn encode_frame(out: &mut Vec<u8>, opcode: u8, payload: &[u8]) {
    out.clear();
    out.push(0x80 | opcode);
    let len = payload.len();
    if len < 126 {
        out.push(len as u8);
    } else if len <= 0xffff {
        out.push(126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(payload);
}

fn decode_frame(buf: &mut BytesMut) -> io::Result<Option<(u8, BytesMut)>> {
    let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidData, m.to_string());
    if buf.len() < 2 {
        return Ok(None);
    }
    let opcode = buf[0] & 0x0f;
    let masked = buf[1] & 0x80 != 0;
    let (len, mut off) = match buf[1] & 0x7f {
        126 => {
            if buf.len() < 4 {
                return Ok(None);
            }
            (usize::from(u16::from_be_bytes([buf[2], buf[3]])), 4usize)
        }
        127 => {
            if buf.len() < 10 {
                return Ok(None);
            }
            let mut b = [0u8; 8];
            b.copy_from_slice(&buf[2..10]);
            let l = u64::from_be_bytes(b);
            if l > MAX_FRAME as u64 {
                return Err(bad("frame too large"));
            }
            (l as usize, 10)
        }
        n => (usize::from(n), 2),
    };
    if len > MAX_FRAME {
        return Err(bad("frame too large"));
    }
    if !masked {
        return Err(bad("client frames must be masked"));
    }
    if buf.len() < off + 4 {
        return Ok(None);
    }
    let mut mask = [0u8; 4];
    mask.copy_from_slice(&buf[off..off + 4]);
    off += 4;
    if buf.len() < off + len {
        return Ok(None);
    }
    buf.advance(off);
    let mut payload = buf.split_to(len);
    for (b, m) in payload.iter_mut().zip(mask.iter().cycle()) {
        *b ^= m;
    }
    Ok(Some((opcode, payload)))
}

async fn read_frame(c: &mut TcpStream, buf: &mut BytesMut) -> io::Result<Option<(u8, BytesMut)>> {
    loop {
        if let Some(f) = decode_frame(buf)? {
            return Ok(Some(f));
        }
        if c.read_buf(buf).await? == 0 {
            return Ok(None);
        }
    }
}

async fn pump(mut client: TcpStream, mut target: TcpStream, mut cbuf: BytesMut) -> io::Result<()> {
    let mut tbuf = vec![0u8; 16 * 1024];
    let mut out: Vec<u8> = Vec::with_capacity(16 * 1024 + 10);
    let mut tick = interval(Duration::from_secs(30));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    tick.tick().await;
    let mut last_rx = Instant::now();
    loop {
        tokio::select! {
            f = read_frame(&mut client, &mut cbuf) => {
                let Some((op, payload)) = f? else { break };
                last_rx = Instant::now();
                match op {
                    OP_BIN | OP_CONT => target.write_all(&payload).await?,
                    OP_TEXT if &payload[..] == b"ping" => {
                        encode_frame(&mut out, OP_TEXT, b"pong");
                        client.write_all(&out).await?;
                    }
                    OP_PING => {
                        encode_frame(&mut out, OP_PONG, &payload);
                        client.write_all(&out).await?;
                    }
                    OP_CLOSE => break,
                    _ => {}
                }
            }
            n = target.read(&mut tbuf) => {
                let n = n?;
                if n == 0 { break; }
                encode_frame(&mut out, OP_BIN, &tbuf[..n]);
                client.write_all(&out).await?;
            }
            _ = tick.tick() => {
                if last_rx.elapsed() > DEAD_AFTER {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "tunnel is dead (no ping)"));
                }
            }
        }
    }
    encode_frame(&mut out, OP_CLOSE, &1000u16.to_be_bytes());
    let _ = client.write_all(&out).await;
    let _ = client.shutdown().await;
    Ok(())
}

// ------------------------------------------------------------------- server

struct Active<'a>(&'a AtomicUsize);
impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

async fn handle(mut client: TcpStream, cfg: &Config, active: &AtomicUsize) -> io::Result<()> {
    let _ = client.set_nodelay(true);
    let n = active.fetch_add(1, Ordering::Relaxed);
    let _guard = Active(active);

    let head = timeout(Duration::from_secs(10), read_head(&mut client)).await;
    let Ok(Ok(Some((head, rest)))) = head else { return Ok(()) };

    macro_rules! refuse {
        ($status:expr, $why:expr) => {{
            log(cfg, format!("refused: {}", $why));
            client.write_all(&simple($status)).await?;
            return Ok(());
        }};
    }
    let Some(req) = parse_request(&head) else { refuse!("404 Not Found", "not a GET request") };
    if n >= cfg.max_conns {
        refuse!("503 Service Unavailable", "too many tunnels");
    }
    if req.path != cfg.path {
        refuse!("404 Not Found", format!("path {}", req.path));
    }
    let h = |k: &str| req.headers.get(k).map(|v| v.to_ascii_lowercase()).unwrap_or_default();
    let key = req.headers.get("sec-websocket-key").cloned().unwrap_or_default();
    if !h("upgrade").contains("websocket") || !h("connection").contains("upgrade") || key.is_empty() {
        refuse!("404 Not Found", "not a WebSocket upgrade");
    }
    if !cfg.token.is_empty() && req.query.get("k") != Some(&cfg.token) {
        refuse!("404 Not Found", "token mismatch");
    }
    let Some(port) = req.query.get("p").and_then(|p| p.parse::<u16>().ok()) else {
        refuse!("404 Not Found", "missing or bad port")
    };
    if !cfg.ports.contains(&port) {
        refuse!("404 Not Found", format!("port {port} not allowed"));
    }
    let name = req.query.get("h").map(|v| v.to_ascii_lowercase()).unwrap_or_default();
    if !valid_name(&name) {
        refuse!("404 Not Found", "missing or bad host");
    }
    let Some(target) = cfg.check_host(&name) else {
        refuse!("404 Not Found", format!("host {name} not allowed"))
    };

    let upstream = match connect_target(&target, port).await {
        Ok(s) => s,
        Err(e) => refuse!("502 Bad Gateway", format!("cannot connect to {name}:{port}: {e}")),
    };
    let _ = upstream.set_nodelay(true);

    let reply = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
        accept_key(&key)
    );
    client.write_all(reply.as_bytes()).await?;
    log(cfg, format!("open {name}:{port}"));
    let started = Instant::now();
    let r = pump(client, upstream, rest).await;
    log(
        cfg,
        format!(
            "close {name}:{port} after {}s{}",
            started.elapsed().as_secs(),
            r.as_ref().err().map(|e| format!(" ({e})")).unwrap_or_default()
        ),
    );
    Ok(())
}

pub async fn serve(listener: TcpListener, cfg: Config, mut stop: watch::Receiver<bool>) -> io::Result<()> {
    let cfg = Arc::new(cfg);
    let active = Arc::new(AtomicUsize::new(0));
    loop {
        tokio::select! {
            r = listener.accept() => match r {
                Ok((s, _)) => {
                    let (cfg, active) = (cfg.clone(), active.clone());
                    tokio::spawn(async move { let _ = handle(s, &cfg, &active).await; });
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
            },
            _ = stop.changed() => return Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accept_key_matches_rfc_6455_example() {
        assert_eq!(accept_key("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    #[test]
    fn host_rules() {
        let mut cfg = Config::default();
        cfg.allow_hosts = vec!["nine.testrun.org".into(), "*.example.org".into()];
        cfg.map.insert("chat.test".into(), "127.0.0.1".into());
        assert!(matches!(cfg.check_host("nine.testrun.org"), Some(Target::Explicit(_))));
        assert!(matches!(cfg.check_host("mx.example.org"), Some(Target::Wildcard(_))));
        assert!(matches!(cfg.check_host("chat.test"), Some(Target::Explicit(a)) if a == "127.0.0.1"));
        assert!(cfg.check_host("evilexample.org").is_none());
        assert!(cfg.check_host("example.org").is_none());
        assert!(cfg.check_host("evil.net").is_none());
        cfg.allow_hosts.push("*".into());
        assert!(matches!(cfg.check_host("anything.net"), Some(Target::Wildcard(_))));
    }

    #[test]
    fn private_addresses_are_not_public() {
        for a in ["127.0.0.1", "10.1.2.3", "192.168.0.9", "172.16.5.5", "169.254.1.1", "0.0.0.0", "100.64.0.1", "::1", "fd00::1", "fe80::1", "::ffff:127.0.0.1"] {
            assert!(!is_public(a.parse().unwrap()), "{a}");
        }
        for a in ["93.184.216.34", "8.8.8.8", "2606:4700:4700::1111"] {
            assert!(is_public(a.parse().unwrap()), "{a}");
        }
    }

    #[test]
    fn parses_requests() {
        let head = "GET /ws?p=993&h=nine.testrun.org&k=a%20b HTTP/1.1\r\nHost: x\r\nUpgrade: WebSocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: abc\r\n\r\n";
        let r = parse_request(head).unwrap();
        assert_eq!(r.path, "/ws");
        assert_eq!(r.query["p"], "993");
        assert_eq!(r.query["k"], "a b");
        assert_eq!(r.headers["upgrade"], "WebSocket");
        assert!(parse_request("POST /ws HTTP/1.1\r\n\r\n").is_none());
        assert!(parse_request("garbage").is_none());
    }

    #[test]
    fn frames_roundtrip_with_masking() {
        // A masked client frame decodes; an unmasked one is rejected.
        let mut buf = BytesMut::from(&[0x82u8, 0x83, 1, 2, 3, 4, b'a' ^ 1, b'b' ^ 2, b'c' ^ 3][..]);
        let (op, p) = decode_frame(&mut buf).unwrap().unwrap();
        assert_eq!((op, &p[..]), (OP_BIN, &b"abc"[..]));
        let mut unmasked = BytesMut::from(&[0x82u8, 0x01, b'x'][..]);
        assert!(decode_frame(&mut unmasked).is_err());
        let mut out = Vec::new();
        encode_frame(&mut out, OP_BIN, &vec![7u8; 70_000]);
        assert_eq!(&out[..4], &[0x82, 127, 0, 0]);
    }
}
