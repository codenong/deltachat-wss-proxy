//! wsbridge-server end to end: the real wsbridge client core -> this server -> echo "mail server",
//! plus raw protocol checks (handshake, ping/pong, every kind of refusal).

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use wsbridge_server::{accept_key, serve, Config};

/// A TCP echo server standing in for the mail server.
async fn echo_server() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            tokio::spawn(async move {
                let mut b = [0u8; 4096];
                while let Ok(n) = s.read(&mut b).await {
                    if n == 0 || s.write_all(&b[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    port
}

async fn start(cfg: Config) -> (u16, watch::Sender<bool>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let (tx, rx) = watch::channel(false);
    tokio::spawn(serve(l, cfg, rx));
    (port, tx)
}

fn masked_frame(op: u8, payload: &[u8]) -> Vec<u8> {
    let mask = [0x12u8, 0x34, 0x56, 0x78];
    let mut o = vec![0x80 | op];
    if payload.len() < 126 {
        o.push(0x80 | payload.len() as u8);
    } else {
        o.push(0x80 | 126);
        o.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    }
    o.extend_from_slice(&mask);
    o.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    o
}

async fn read_server_frame(s: &mut TcpStream) -> (u8, Vec<u8>) {
    let mut h = [0u8; 2];
    s.read_exact(&mut h).await.unwrap();
    assert_eq!(h[1] & 0x80, 0, "server frames must not be masked");
    let mut len = usize::from(h[1] & 0x7f);
    if len == 126 {
        let mut b = [0u8; 2];
        s.read_exact(&mut b).await.unwrap();
        len = usize::from(u16::from_be_bytes(b));
    }
    let mut p = vec![0u8; len];
    s.read_exact(&mut p).await.unwrap();
    (h[0] & 0x0f, p)
}

/// Sends an upgrade request and returns the response head (up to the blank line).
async fn upgrade(port: u16, target: &str, extra: &str) -> (TcpStream, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let req = format!(
        "GET {target} HTTP/1.1\r\nHost: bridge.example\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n{extra}\r\n"
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if s.read(&mut b).await.unwrap() == 0 {
            break;
        }
        head.push(b[0]);
    }
    (s, String::from_utf8(head).unwrap())
}

fn first_line(head: &str) -> &str {
    head.lines().next().unwrap_or("")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_client_through_the_server() {
    let echo = echo_server().await;
    let (port, _stop) = start(Config {
        allow_hosts: vec!["localhost".into()],
        ports: vec![echo],
        ..Config::default()
    })
    .await;

    // The actual wsbridge client core, in ws:// mode (allowed for localhost only).
    let client = wsbridge_core::Config {
        url: format!("ws://127.0.0.1:{port}/ws"),
        port: 0,
        ports: vec![echo],
        ..wsbridge_core::Config::default()
    };
    let bridge = tokio::task::spawn_blocking(move || wsbridge_core::Bridge::start(client)).await.unwrap().unwrap();

    let mut c = TcpStream::connect(bridge.local_addr()).await.unwrap();
    c.write_all(&[5, 1, 0]).await.unwrap();
    let mut r = [0u8; 2];
    c.read_exact(&mut r).await.unwrap();
    assert_eq!(r, [5, 0]);
    let mut req = vec![5, 1, 0, 3, 9];
    req.extend_from_slice(b"localhost");
    req.extend_from_slice(&echo.to_be_bytes());
    c.write_all(&req).await.unwrap();
    let mut rep = [0u8; 10];
    c.read_exact(&mut rep).await.unwrap();
    assert_eq!(rep[1], 0, "SOCKS5 connect must succeed");

    // Small and large payloads, both directions.
    for size in [9usize, 4000, 40_000] {
        let data: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        c.write_all(&data).await.unwrap();
        let mut got = vec![0u8; size];
        tokio::time::timeout(Duration::from_secs(5), c.read_exact(&mut got)).await.unwrap().unwrap();
        assert_eq!(got, data, "echo of {size} bytes");
    }
    drop(c);
    tokio::task::spawn_blocking(move || bridge.stop()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handshake_ping_pong_and_data() {
    let echo = echo_server().await;
    let (port, _stop) = start(Config {
        allow_hosts: vec!["localhost".into()],
        ports: vec![echo],
        ..Config::default()
    })
    .await;
    let (mut s, head) = upgrade(port, &format!("/ws?p={echo}&h=localhost"), "").await;
    assert_eq!(first_line(&head), "HTTP/1.1 101 Switching Protocols");
    assert!(head.contains(&format!("Sec-WebSocket-Accept: {}", accept_key("dGhlIHNhbXBsZSBub25jZQ=="))));
    assert!(head.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo="));

    s.write_all(&masked_frame(1, b"ping")).await.unwrap();
    assert_eq!(read_server_frame(&mut s).await, (1, b"pong".to_vec()), "text ping is answered, not forwarded");

    s.write_all(&masked_frame(2, b"hello")).await.unwrap();
    assert_eq!(read_server_frame(&mut s).await, (2, b"hello".to_vec()), "binary goes to the target and back");

    s.write_all(&masked_frame(9, b"xyz")).await.unwrap();
    assert_eq!(read_server_frame(&mut s).await, (10, b"xyz".to_vec()), "ping frame gets a pong frame");

    s.write_all(&masked_frame(8, &1000u16.to_be_bytes())).await.unwrap();
    assert_eq!(read_server_frame(&mut s).await.0, 8, "close is answered with close");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn everything_else_is_a_plain_404() {
    let echo = echo_server().await;
    let (port, _stop) = start(Config {
        allow_hosts: vec!["localhost".into(), "*.example.org".into()],
        ports: vec![echo],
        token: "sekret".into(),
        ..Config::default()
    })
    .await;
    let good = format!("/ws?p={echo}&h=localhost&k=sekret");
    assert_eq!(first_line(&upgrade(port, &good, "").await.1), "HTTP/1.1 101 Switching Protocols");

    let cases: Vec<(&str, String)> = vec![
        ("wrong path", format!("/x?p={echo}&h=localhost&k=sekret")),
        ("missing token", format!("/ws?p={echo}&h=localhost")),
        ("wrong token", format!("/ws?p={echo}&h=localhost&k=nope")),
        ("port not allowed", "/ws?p=25&h=localhost&k=sekret".to_string()),
        ("missing port", "/ws?h=localhost&k=sekret".to_string()),
        ("host not allowed", format!("/ws?p={echo}&h=evil.net&k=sekret")),
        ("suffix trick", format!("/ws?p={echo}&h=evilexample.org&k=sekret")),
        ("bad host chars", format!("/ws?p={echo}&h=a%20b&k=sekret")),
        ("missing host", format!("/ws?p={echo}&k=sekret")),
    ];
    for (what, target) in cases {
        let (_s, head) = upgrade(port, &target, "").await;
        assert_eq!(first_line(&head), "HTTP/1.1 404 Not Found", "{what}");
    }

    // Not an upgrade request at all.
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    s.write_all(b"GET /ws?p=1&h=localhost HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
    let mut resp = String::new();
    s.read_to_string(&mut resp).await.unwrap();
    assert!(resp.starts_with("HTTP/1.1 404 Not Found"), "{resp}");

    // Nothing listens on the target: 502.
    let (_s, head) = upgrade(port, &format!("/ws?p={}&h=localhost&k=sekret", echo.wrapping_add(1)), "").await;
    assert_ne!(first_line(&head), "HTTP/1.1 101 Switching Protocols");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wildcard_never_reaches_private_addresses_but_map_can() {
    let echo = echo_server().await;
    // "*" allows any name, but 127.0.0.1 is loopback: refused.
    let (port, _stop) = start(Config { allow_hosts: vec!["*".into()], ports: vec![echo], ..Config::default() }).await;
    let (_s, head) = upgrade(port, &format!("/ws?p={echo}&h=127.0.0.1"), "").await;
    assert_eq!(first_line(&head), "HTTP/1.1 502 Bad Gateway");
    let (_s, head) = upgrade(port, &format!("/ws?p={echo}&h=localhost"), "").await;
    assert_eq!(first_line(&head), "HTTP/1.1 502 Bad Gateway");

    // An operator-mapped name may point at the local machine (a relay on the same server).
    let mut cfg = Config { ports: vec![echo], ..Config::default() };
    cfg.map.insert("chat.example.org".into(), "127.0.0.1".into());
    let (port, _stop2) = start(cfg).await;
    let (mut s, head) = upgrade(port, &format!("/ws?p={echo}&h=Chat.Example.org"), "").await;
    assert_eq!(first_line(&head), "HTTP/1.1 101 Switching Protocols");
    s.write_all(&masked_frame(2, b"mapped")).await.unwrap();
    assert_eq!(read_server_frame(&mut s).await, (2, b"mapped".to_vec()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connection_limit_is_enforced() {
    let echo = echo_server().await;
    let (port, _stop) = start(Config {
        allow_hosts: vec!["localhost".into()],
        ports: vec![echo],
        max_conns: 1,
        ..Config::default()
    })
    .await;
    let (_first, head) = upgrade(port, &format!("/ws?p={echo}&h=localhost"), "").await;
    assert_eq!(first_line(&head), "HTTP/1.1 101 Switching Protocols");
    let (_second, head) = upgrade(port, &format!("/ws?p={echo}&h=localhost"), "").await;
    assert_eq!(first_line(&head), "HTTP/1.1 503 Service Unavailable");
}
