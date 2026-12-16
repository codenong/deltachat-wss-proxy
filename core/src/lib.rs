//! Local SOCKS5 proxy that tunnels every connection through a WebSocket
//! (`wss://`) to a bridge, for example a Cloudflare Worker.
//!
//! Protocol towards the bridge (see `worker/_worker.js`):
//! `GET <path>?relay=<id>&k=<token>&p=<port>&h=<host>` with an upgrade to WebSocket.
//! Binary messages carry the byte stream, the text message `ping` is answered with `pong`.
//! The TLS session between the application and the mail server stays end-to-end.

mod ffi;
mod socks;
mod ws;

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::BytesMut;
use socket2::{SockRef, TcpKeepalive};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{lookup_host, TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::time::{interval, sleep, timeout, Instant, MissedTickBehavior};
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};
use tokio_rustls::{client::TlsStream, TlsConnector};

use ws::Rng;

/// Interval of application-level keepalive messages.
const PING_EVERY: Duration = Duration::from_secs(25);
/// The tunnel is considered dead when nothing arrived for this long.
const DEAD_AFTER: Duration = Duration::from_secs(80);

#[derive(Clone, Debug)]
pub struct Config {
    /// Bridge URL, e.g. `wss://example.pages.dev/ws`.
    pub url: String,
    /// Shared secret, sent as `k=`.
    pub token: String,
    /// Relay id (e.g. `0x1024`), sent as `relay=`. Empty: not sent.
    pub relay: String,
    /// Hostname to request from the bridge (`h=`). Empty: the hostname
    /// from the SOCKS5 request is used.
    pub sni: String,
    /// Local address to listen on: 127.0.0.1 unless the embedding program sets it.
    /// It can NOT be set through `key=value` settings (`from_lines`, `set`, the C API),
    /// so the Android and iOS apps always stay on loopback. Only the Linux CLI
    /// (built with the `custom-listen` feature) offers `--listen`.
    pub listen: IpAddr,
    /// Local listen port.
    pub port: u16,
    /// Destination ports that are accepted.
    pub ports: Vec<u16>,
    /// Size of the read buffer per direction.
    pub buffer: usize,
    /// TCP keepalive towards the bridge: idle time and probe interval in seconds.
    pub keepalive_idle: u64,
    pub keepalive_interval: u64,
    /// Extra trusted root certificate (PEM), for private CAs and tests.
    pub ca_pem: String,
    pub verbose: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            url: String::new(),
            token: String::new(),
            relay: String::new(),
            sni: String::new(),
            listen: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 1080,
            ports: vec![143, 443, 465, 587, 993],
            buffer: 4096,
            keepalive_idle: 45,
            keepalive_interval: 10,
            ca_pem: String::new(),
            verbose: false,
        }
    }
}

impl Config {
    /// Parses `key=value` lines (`#` starts a comment).
    pub fn from_lines(text: &str) -> Result<Config, String> {
        let mut c = Config::default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (k, v) = line.split_once('=').ok_or_else(|| format!("bad line: {line}"))?;
            c.set(k.trim(), v.trim())?;
        }
        Ok(c)
    }

    pub fn set(&mut self, key: &str, v: &str) -> Result<(), String> {
        let num = |v: &str| v.parse::<u64>().map_err(|_| format!("{key}: not a number"));
        match key {
            "url" => self.url = v.into(),
            "token" => self.token = v.into(),
            "relay" => self.relay = v.into(),
            "sni" => self.sni = v.into(),
            "port" => self.port = u16::try_from(num(v)?).map_err(|_| "port out of range")?,
            "ports" => {
                self.ports = v
                    .split(',')
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| s.trim().parse::<u16>().map_err(|_| "ports: bad number".to_string()))
                    .collect::<Result<_, _>>()?
            }
            "buffer" => self.buffer = (num(v)? as usize).clamp(512, 65536),
            "keepalive_idle" => self.keepalive_idle = num(v)?,
            "keepalive_interval" => self.keepalive_interval = num(v)?,
            "ca_pem" => self.ca_pem = v.replace("\\n", "\n"),
            "verbose" => self.verbose = matches!(v, "1" | "true" | "yes"),
            _ => return Err(format!("unknown setting {key:?}")),
        }
        Ok(())
    }

    pub fn endpoint(&self) -> Result<Endpoint, String> {
        Endpoint::parse(&self.url)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub tls: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
    pub query: String,
}

impl Endpoint {
    pub fn parse(url: &str) -> Result<Endpoint, String> {
        let (tls, rest) = if let Some(r) = url.strip_prefix("wss://") {
            (true, r)
        } else if let Some(r) = url.strip_prefix("ws://") {
            (false, r)
        } else {
            return Err("url must start with wss://".into());
        };
        let end = rest.find(['/', '?']).unwrap_or(rest.len());
        let (authority, tail) = rest.split_at(end);
        let (host, port) = if let Some(h) = authority.strip_prefix('[') {
            let (h, p) = h.split_once(']').ok_or("bad IPv6 address in url")?;
            (h.to_string(), p.strip_prefix(':'))
        } else {
            match authority.rsplit_once(':') {
                Some((h, p)) => (h.to_string(), Some(p)),
                None => (authority.to_string(), None),
            }
        };
        if host.is_empty() {
            return Err("url has no host".into());
        }
        let port = match port {
            Some(p) => p.parse::<u16>().map_err(|_| "bad port in url")?,
            None if tls => 443,
            None => 80,
        };
        if !tls && !matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1") {
            return Err("ws:// (without TLS) is only allowed for localhost".into());
        }
        let (path, query) = match tail.split_once('?') {
            Some((p, q)) => (p, q),
            None => (tail, ""),
        };
        let path = if path.is_empty() || path == "/" { "/ws" } else { path };
        Ok(Endpoint { tls, host, port, path: path.into(), query: query.into() })
    }

    fn host_header(&self) -> String {
        let h = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        let default = if self.tls { 443 } else { 80 };
        if self.port == default { h } else { format!("{h}:{}", self.port) }
    }
}

fn pct(v: &str) -> String {
    let mut o = String::with_capacity(v.len());
    for b in v.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

/// Request target for one connection.
pub fn request_target(cfg: &Config, ep: &Endpoint, port: u16, host: &str) -> String {
    let mut q = ep.query.clone();
    let mut add = |k: &str, v: &str, only_if_missing: bool| {
        if only_if_missing && q.split('&').any(|p| p.split('=').next() == Some(k)) {
            return;
        }
        if !q.is_empty() {
            q.push('&');
        }
        q.push_str(k);
        q.push('=');
        q.push_str(&pct(v));
    };
    if !cfg.relay.is_empty() {
        add("relay", &cfg.relay, true);
    }
    if !cfg.token.is_empty() {
        add("k", &cfg.token, true);
    }
    add("p", &port.to_string(), false);
    add("h", host, false);
    format!("{}?{q}", ep.path)
}

/// Shared state: shutdown, network-change notification and statistics.
pub struct Ctl {
    shutdown: watch::Sender<bool>,
    net: watch::Sender<u64>,
    active: AtomicUsize,
    last_error: Mutex<String>,
    verbose: bool,
}

impl Ctl {
    pub fn new(verbose: bool) -> Arc<Ctl> {
        Arc::new(Ctl {
            shutdown: watch::channel(false).0,
            net: watch::channel(0).0,
            active: AtomicUsize::new(0),
            last_error: Mutex::new(String::new()),
            verbose,
        })
    }
    pub fn stop(&self) {
        // `send_replace` stores the value even when nobody is subscribed yet, so a stop that
        // arrives right after the start is not lost (`send` would drop it).
        self.shutdown.send_replace(true);
    }
    /// Drops all tunnels so that applications reconnect on the new network.
    pub fn network_changed(&self) {
        self.net.send_modify(|g| *g += 1);
    }
    pub fn active(&self) -> usize {
        self.active.load(Ordering::Relaxed)
    }
    pub fn last_error(&self) -> String {
        self.last_error.lock().map(|e| e.clone()).unwrap_or_default()
    }
    fn log(&self, msg: impl AsRef<str>) {
        if self.verbose {
            eprintln!("[wsbridge] {}", msg.as_ref());
        }
    }
    fn note_error(&self, msg: String) {
        self.log(format!("error: {msg}"));
        if let Ok(mut e) = self.last_error.lock() {
            *e = msg;
        }
    }
}

/// Completes when shutdown was requested, also if that happened before the call.
async fn stopped(rx: &mut watch::Receiver<bool>) {
    // The guard returned by `wait_for` is dropped at the end of this statement
    // (it must not live across an await, it is not `Send`).
    let _ = rx.wait_for(|v| *v).await;
}

struct ActiveGuard<'a>(&'a Ctl);
impl<'a> ActiveGuard<'a> {
    fn new(c: &'a Ctl) -> Self {
        c.active.fetch_add(1, Ordering::Relaxed);
        ActiveGuard(c)
    }
}
impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::Relaxed);
    }
}

struct Ctx {
    cfg: Config,
    ep: Endpoint,
    tls: Option<TlsConnector>,
    ctl: Arc<Ctl>,
}

enum Conn {
    Tls(Box<TlsStream<TcpStream>>),
    Plain(TcpStream),
}

fn other(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::Other, msg.into())
}

fn make_connector(cfg: &Config) -> io::Result<TlsConnector> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if !cfg.ca_pem.is_empty() {
        for cert in rustls_pemfile::certs(&mut cfg.ca_pem.as_bytes()) {
            roots.add(cert?).map_err(|e| other(format!("bad CA certificate: {e}")))?;
        }
    }
    #[allow(deprecated)]
    let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| other(e.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

fn tune(s: &TcpStream, cfg: &Config) {
    let _ = s.set_nodelay(true);
    let mut ka = TcpKeepalive::new().with_time(Duration::from_secs(cfg.keepalive_idle));
    #[cfg(any(target_os = "linux", target_os = "android", target_os = "macos", target_os = "ios"))]
    {
        ka = ka.with_interval(Duration::from_secs(cfg.keepalive_interval)).with_retries(3);
    }
    let _ = SockRef::from(s).set_tcp_keepalive(&ka);
}

async fn open(ctx: &Ctx, host: &str, port: u16) -> io::Result<(Conn, BytesMut)> {
    let ep = &ctx.ep;
    let mut last = other("no address for the bridge host");
    let mut tcp = None;
    for addr in lookup_host((ep.host.as_str(), ep.port)).await? {
        match timeout(Duration::from_secs(10), TcpStream::connect(addr)).await {
            Ok(Ok(s)) => {
                tcp = Some(s);
                break;
            }
            Ok(Err(e)) => last = e,
            Err(_) => last = other("timeout connecting to the bridge"),
        }
    }
    let tcp = tcp.ok_or(last)?;
    tune(&tcp, &ctx.cfg);

    let target = request_target(&ctx.cfg, ep, port, host);
    let host_header = ep.host_header();
    let mut rng = Rng::new();
    match &ctx.tls {
        Some(connector) => {
            let name = ServerName::try_from(ep.host.clone()).map_err(|e| other(e.to_string()))?;
            let mut s = connector.connect(name, tcp).await?;
            let left = ws::handshake(&mut s, &mut rng, &host_header, &target).await?;
            Ok((Conn::Tls(Box::new(s)), left))
        }
        None => {
            let mut s = tcp;
            let left = ws::handshake(&mut s, &mut rng, &host_header, &target).await?;
            Ok((Conn::Plain(s), left))
        }
    }
}

/// Copies data between the local client and the WebSocket until one side ends.
async fn pump<S>(client: &mut TcpStream, wsock: &mut S, mut wbuf: BytesMut, ctx: &Ctx) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut rng = Rng::new();
    let mut net_rx = ctx.ctl.net.subscribe();
    let mut sd_rx = ctx.ctl.shutdown.subscribe();
    let mut cbuf = vec![0u8; ctx.cfg.buffer];
    let mut out: Vec<u8> = Vec::with_capacity(ctx.cfg.buffer + 14);
    let mut tick = interval(PING_EVERY);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    tick.tick().await;
    let mut last_rx = Instant::now();

    let result: io::Result<()> = async {
        loop {
            tokio::select! {
                n = client.read(&mut cbuf) => {
                    let n = n?;
                    if n == 0 { break; }
                    ws::encode_frame(&mut out, &mut rng, ws::OP_BIN, &cbuf[..n]);
                    ws::write_all_flush(wsock, &out).await?;
                }
                f = ws::read_frame(wsock, &mut wbuf) => {
                    let Some((op, payload)) = f? else { break };
                    last_rx = Instant::now();
                    match op {
                        ws::OP_BIN | ws::OP_CONT => client.write_all(&payload).await?,
                        ws::OP_PING => {
                            ws::encode_frame(&mut out, &mut rng, ws::OP_PONG, &payload);
                            ws::write_all_flush(wsock, &out).await?;
                        }
                        ws::OP_CLOSE => break,
                        _ => {}
                    }
                }
                _ = tick.tick() => {
                    if last_rx.elapsed() > DEAD_AFTER {
                        return Err(other("tunnel is dead (no data or pong)"));
                    }
                    ws::encode_frame(&mut out, &mut rng, ws::OP_TEXT, b"ping");
                    ws::write_all_flush(wsock, &out).await?;
                }
                _ = net_rx.changed() => break,
                _ = stopped(&mut sd_rx) => break,
            }
        }
        Ok(())
    }
    .await;

    // Best effort: tell the bridge we are done.
    ws::encode_frame(&mut out, &mut rng, ws::OP_CLOSE, &1000u16.to_be_bytes());
    let _ = ws::write_all_flush(wsock, &out).await;
    let _ = wsock.shutdown().await;
    let _ = client.shutdown().await;
    result
}

async fn handle(mut client: TcpStream, ctx: &Ctx) -> io::Result<()> {
    let _ = client.set_nodelay(true);
    let req = timeout(Duration::from_secs(10), socks::read_request(&mut client))
        .await
        .map_err(|_| other("SOCKS5 handshake timeout"))??;
    if !ctx.cfg.ports.contains(&req.port) {
        client.write_all(&socks::reply(socks::REP_NOT_ALLOWED)).await?;
        return Err(other(format!("refused {}:{} (port not allowed)", req.host, req.port)));
    }
    let host = if ctx.cfg.sni.is_empty() { req.host.clone() } else { ctx.cfg.sni.clone() };
    ctx.ctl.log(format!("open {}:{} (bridge host {host})", req.host, req.port));
    let _guard = ActiveGuard::new(&ctx.ctl);

    let opened = timeout(Duration::from_secs(20), open(ctx, &host, req.port)).await;
    let (conn, wbuf) = match opened {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            client.write_all(&socks::reply(socks::REP_REFUSED)).await?;
            return Err(e);
        }
        Err(_) => {
            client.write_all(&socks::reply(socks::REP_HOST_UNREACHABLE)).await?;
            return Err(other("timeout opening the tunnel"));
        }
    };
    client.write_all(&socks::reply(socks::REP_SUCCEEDED)).await?;
    let started = Instant::now();
    let r = match conn {
        Conn::Tls(mut s) => pump(&mut client, &mut *s, wbuf, ctx).await,
        Conn::Plain(mut s) => pump(&mut client, &mut s, wbuf, ctx).await,
    };
    ctx.ctl.log(format!(
        "close {}:{} after {}s{}",
        req.host,
        req.port,
        started.elapsed().as_secs(),
        r.as_ref().err().map(|e| format!(" ({e})")).unwrap_or_default()
    ));
    r
}

/// Binds the local listener to `cfg.listen` (127.0.0.1 by default).
pub async fn bind(cfg: &Config) -> io::Result<TcpListener> {
    TcpListener::bind((cfg.listen, cfg.port)).await
}

pub async fn serve(listener: TcpListener, cfg: Config, ctl: Arc<Ctl>) -> io::Result<()> {
    let ep = cfg.endpoint().map_err(other)?;
    let tls = if ep.tls { Some(make_connector(&cfg)?) } else { None };
    ctl.log(format!("listening on {}", listener.local_addr()?));
    let ctx = Arc::new(Ctx { cfg, ep, tls, ctl: ctl.clone() });
    let mut sd = ctl.shutdown.subscribe();
    loop {
        tokio::select! {
            r = listener.accept() => match r {
                Ok((s, _)) => {
                    let ctx = ctx.clone();
                    tokio::spawn(async move {
                        if let Err(e) = handle(s, &ctx).await {
                            // Applications closing their side abruptly is normal.
                            use io::ErrorKind::{BrokenPipe, ConnectionReset, UnexpectedEof};
                            if !matches!(e.kind(), BrokenPipe | ConnectionReset | UnexpectedEof) {
                                ctx.ctl.note_error(e.to_string());
                            }
                        }
                    });
                }
                Err(e) => {
                    ctl.note_error(format!("accept: {e}"));
                    sleep(Duration::from_millis(200)).await;
                }
            },
            _ = stopped(&mut sd) => return Ok(()),
        }
    }
}

/// A running bridge on its own thread (used by the mobile apps).
pub struct Bridge {
    ctl: Arc<Ctl>,
    thread: Option<std::thread::JoinHandle<()>>,
    addr: SocketAddr,
}

impl Bridge {
    pub fn start(cfg: Config) -> Result<Bridge, String> {
        cfg.endpoint()?;
        let ctl = Ctl::new(cfg.verbose);
        let (tx, rx) = std::sync::mpsc::channel::<Result<SocketAddr, String>>();
        let ctl2 = ctl.clone();
        let thread = std::thread::Builder::new()
            .name("wsbridge".into())
            .stack_size(1 << 20)
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .max_blocking_threads(2)
                    .thread_keep_alive(Duration::from_secs(1))
                    .build();
                let rt = match rt {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = tx.send(Err(e.to_string()));
                        return;
                    }
                };
                rt.block_on(async move {
                    let listener = match bind(&cfg).await {
                        Ok(l) => l,
                        Err(e) => {
                            let _ = tx.send(Err(format!("cannot listen on {}:{}: {e}", cfg.listen, cfg.port)));
                            return;
                        }
                    };
                    match listener.local_addr() {
                        Ok(a) => {
                            let _ = tx.send(Ok(a));
                        }
                        Err(e) => {
                            let _ = tx.send(Err(e.to_string()));
                            return;
                        }
                    }
                    if let Err(e) = serve(listener, cfg, ctl2.clone()).await {
                        ctl2.note_error(e.to_string());
                    }
                });
            })
            .map_err(|e| e.to_string())?;
        match rx.recv() {
            Ok(Ok(addr)) => Ok(Bridge { ctl, thread: Some(thread), addr }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => Err("bridge thread ended unexpectedly".into()),
        }
    }
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }
    pub fn network_changed(&self) {
        self.ctl.network_changed();
    }
    pub fn active(&self) -> usize {
        self.ctl.active()
    }
    pub fn last_error(&self) -> String {
        self.ctl.last_error()
    }
    pub fn stop(mut self) {
        self.ctl.stop();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.ctl.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_urls() {
        let e = Endpoint::parse("wss://a.pages.dev/ws?x=1").unwrap();
        assert_eq!((e.tls, e.host.as_str(), e.port, e.path.as_str(), e.query.as_str()), (true, "a.pages.dev", 443, "/ws", "x=1"));
        assert_eq!(Endpoint::parse("wss://a.example:8443").unwrap().path, "/ws");
        assert_eq!(Endpoint::parse("wss://[::1]:9/x").unwrap().host, "::1");
        assert!(Endpoint::parse("ws://127.0.0.1:8787/ws").is_ok());
        assert!(Endpoint::parse("ws://example.org/ws").is_err());
        assert!(Endpoint::parse("https://example.org").is_err());
        assert!(Endpoint::parse("wss://").is_err());
    }

    #[test]
    fn target_has_all_parameters() {
        let cfg = Config {
            url: "wss://a.example/ws".into(),
            token: "t k".into(),
            relay: "0x1024".into(),
            ..Config::default()
        };
        let ep = cfg.endpoint().unwrap();
        assert_eq!(
            request_target(&cfg, &ep, 993, "nine.testrun.org"),
            "/ws?relay=0x1024&k=t%20k&p=993&h=nine.testrun.org"
        );
        // Values already present in the URL are not repeated.
        let cfg = Config { url: "wss://a.example/ws?relay=0x1&k=abc".into(), relay: "0x2".into(), token: "zzz".into(), ..Config::default() };
        let ep = cfg.endpoint().unwrap();
        assert_eq!(request_target(&cfg, &ep, 465, "h.example"), "/ws?relay=0x1&k=abc&p=465&h.example".replace("&h.example", "&h=h.example"));
    }

    #[test]
    fn listen_address_is_loopback_and_not_a_setting() {
        assert_eq!(Config::default().listen, IpAddr::V4(Ipv4Addr::LOCALHOST));
        // Neither the settings text (Android/iOS config, C API) nor `set` can change it.
        assert!(Config::from_lines("listen=0.0.0.0").is_err());
        assert!(Config::from_lines("host=0.0.0.0").is_err());
        assert!(Config::default().set("listen", "0.0.0.0").is_err());
    }

    #[test]
    fn default_ports_include_https() {
        // Delta Chat contacts a relay's HTTPS port (443) when adding it.
        let p = Config::default().ports;
        for port in [143, 443, 465, 587, 993] {
            assert!(p.contains(&port), "{port}");
        }
        assert!(!p.contains(&25));
    }

    #[test]
    fn config_lines() {
        let c = Config::from_lines("# c\nurl=wss://x/ws\nport=2080\nports=993, 465\nsni=a.example\nverbose=1\n").unwrap();
        assert_eq!((c.port, c.ports.clone(), c.sni.as_str(), c.verbose), (2080, vec![993, 465], "a.example", true));
        assert!(Config::from_lines("nope=1").is_err());
    }

    #[test]
    fn base64_works() {
        assert_eq!(ws::base64(b"Man"), "TWFu");
        assert_eq!(ws::base64(b"Ma"), "TWE=");
        assert_eq!(ws::base64(b"M"), "TQ==");
    }

    #[test]
    fn frames_roundtrip() {
        let mut rng = Rng::new();
        let mut out = Vec::new();
        for len in [0usize, 1, 125, 126, 65535, 65536, 100_000] {
            let payload: Vec<u8> = (0..len).map(|i| (i % 253) as u8).collect();
            ws::encode_frame(&mut out, &mut rng, ws::OP_BIN, &payload);
            let mut buf = BytesMut::from(&out[..]);
            let (op, p) = ws::decode_frame(&mut buf).unwrap().unwrap();
            assert_eq!((op, &p[..]), (ws::OP_BIN, &payload[..]));
            assert!(buf.is_empty());
            let mut partial = BytesMut::from(&out[..out.len() - 1]);
            assert!(ws::decode_frame(&mut partial).unwrap().is_none());
        }
    }

    #[tokio::test]
    async fn socks_request_parsing() {
        let (mut a, mut b) = tokio::io::duplex(256);
        let t = tokio::spawn(async move { socks::read_request(&mut b).await });
        a.write_all(&[5, 1, 0]).await.unwrap();
        let mut m = [0u8; 2];
        a.read_exact(&mut m).await.unwrap();
        assert_eq!(m, [5, 0]);
        let mut req = vec![5, 1, 0, 3, 3];
        req.extend_from_slice(b"a.b");
        req.extend_from_slice(&993u16.to_be_bytes());
        a.write_all(&req).await.unwrap();
        assert_eq!(t.await.unwrap().unwrap(), socks::Request { host: "a.b".into(), port: 993 });
    }
}
