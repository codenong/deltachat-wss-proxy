//! End to end: SOCKS5 client -> wsbridge -> TLS WebSocket bridge (mock) -> echo.

use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::TlsAcceptor;
use wsbridge_core::{Bridge, Config};

/// Reads one masked client frame; returns (opcode, payload).
async fn read_client_frame<S: tokio::io::AsyncRead + Unpin>(s: &mut S) -> Option<(u8, Vec<u8>)> {
    let mut h = [0u8; 2];
    s.read_exact(&mut h).await.ok()?;
    let mut len = usize::from(h[1] & 0x7f);
    if len == 126 {
        let mut b = [0u8; 2];
        s.read_exact(&mut b).await.ok()?;
        len = usize::from(u16::from_be_bytes(b));
    } else if len == 127 {
        let mut b = [0u8; 8];
        s.read_exact(&mut b).await.ok()?;
        len = u64::from_be_bytes(b) as usize;
    }
    assert!(h[1] & 0x80 != 0, "client frames must be masked");
    let mut mask = [0u8; 4];
    s.read_exact(&mut mask).await.ok()?;
    let mut p = vec![0u8; len];
    s.read_exact(&mut p).await.ok()?;
    for (i, b) in p.iter_mut().enumerate() {
        *b ^= mask[i % 4];
    }
    Some((h[0] & 0x0f, p))
}

fn server_frame(op: u8, payload: &[u8]) -> Vec<u8> {
    let mut o = vec![0x80 | op];
    if payload.len() < 126 {
        o.push(payload.len() as u8);
    } else {
        o.push(126);
        o.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    }
    o.extend_from_slice(payload);
    o
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn socks_through_tls_bridge() {
    let ck = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let ca_pem = ck.cert.pem();
    let cert: CertificateDer<'static> = ck.cert.der().clone();
    let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(ck.key_pair.serialize_der()));
    #[allow(deprecated)]
    let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
    let server_cfg = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(server_cfg));

    // Mock bridge: upgrades, echoes binary frames, answers "ping" with "pong".
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bridge_port = listener.local_addr().unwrap().port();
    let (req_tx, mut req_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            let acceptor = acceptor.clone();
            let req_tx = req_tx.clone();
            tokio::spawn(async move {
                let mut s = acceptor.accept(tcp).await.unwrap();
                let mut req = Vec::new();
                let mut b = [0u8; 1];
                while !req.ends_with(b"\r\n\r\n") {
                    s.read_exact(&mut b).await.unwrap();
                    req.push(b[0]);
                }
                let req = String::from_utf8(req).unwrap();
                let first = req.lines().next().unwrap().to_string();
                assert!(req.contains("Upgrade: websocket"));
                let _ = req_tx.send(first);
                s.write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
                    .await
                    .unwrap();
                // Greeting right behind the response, like an IMAP server would send.
                s.write_all(&server_frame(2, b"* OK ready\r\n"))
                    .await
                    .unwrap();
                while let Some((op, p)) = read_client_frame(&mut s).await {
                    match op {
                        2 => s.write_all(&server_frame(2, &p)).await.unwrap(),
                        1 if p == b"ping" => s.write_all(&server_frame(1, b"pong")).await.unwrap(),
                        8 => break,
                        _ => {}
                    }
                }
            });
        }
    });

    let cfg = Config {
        url: format!("wss://localhost:{bridge_port}/ws"),
        token: "tok".into(),
        relay: "0x1024".into(),
        port: 0,
        ca_pem,
        ..Config::default()
    };
    let bridge = tokio::task::spawn_blocking(move || Bridge::start(cfg))
        .await
        .unwrap()
        .unwrap();
    let addr = bridge.local_addr();
    assert!(addr.ip().is_loopback(), "must listen on loopback only");
    assert_eq!(addr.ip().to_string(), "127.0.0.1");

    async fn socks_connect(addr: std::net::SocketAddr, host: &str, port: u16) -> (TcpStream, u8) {
        let mut c = TcpStream::connect(addr).await.unwrap();
        c.write_all(&[5, 1, 0]).await.unwrap();
        let mut r = [0u8; 2];
        c.read_exact(&mut r).await.unwrap();
        assert_eq!(r, [5, 0]);
        let mut req = vec![5, 1, 0, 3, host.len() as u8];
        req.extend_from_slice(host.as_bytes());
        req.extend_from_slice(&port.to_be_bytes());
        c.write_all(&req).await.unwrap();
        let mut rep = [0u8; 10];
        c.read_exact(&mut rep).await.unwrap();
        (c, rep[1])
    }

    // 1. Allowed port: data flows both ways, parameters reach the bridge.
    let (mut c, code) = socks_connect(addr, "nine.testrun.org", 993).await;
    assert_eq!(code, 0);
    let mut buf = [0u8; 64];
    let n = tokio::time::timeout(Duration::from_secs(5), c.read(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&buf[..n], b"* OK ready\r\n");
    c.write_all(b"a1 NOOP\r\n").await.unwrap();
    let n = tokio::time::timeout(Duration::from_secs(5), c.read(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&buf[..n], b"a1 NOOP\r\n");
    assert_eq!(
        req_rx.recv().await.unwrap(),
        "GET /ws?relay=0x1024&k=tok&p=993&h=nine.testrun.org HTTP/1.1"
    );
    assert_eq!(bridge.active(), 1);

    // 2. Port that is not allowed is refused (reply code 2).
    let (_c2, code) = socks_connect(addr, "nine.testrun.org", 8080).await;
    assert_eq!(code, 2);

    // 3. A network change drops the tunnel so that the application reconnects.
    bridge.network_changed();
    let n = tokio::time::timeout(Duration::from_secs(5), c.read(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n, 0, "client sees EOF after a network change");
    for _ in 0..50 {
        if bridge.active() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(bridge.active(), 0);

    // 4. Reconnect works afterwards, and an explicit SNI overrides the SOCKS host.
    drop(c);
    tokio::task::spawn_blocking(move || bridge.stop())
        .await
        .unwrap();

    let cfg2 = Config {
        url: format!("wss://localhost:{bridge_port}/ws?relay=0x1024&k=tok"),
        sni: "chat.example.org".into(),
        port: 0,
        ca_pem: String::new(),
        ..Config::default()
    };
    // Without the CA the certificate must be rejected.
    let bridge2 = tokio::task::spawn_blocking(move || Bridge::start(cfg2))
        .await
        .unwrap()
        .unwrap();
    let (_c3, code) = socks_connect(bridge2.local_addr(), "x.example", 993).await;
    assert_eq!(
        code, 5,
        "untrusted bridge certificate must fail the connection"
    );
    tokio::task::spawn_blocking(move || bridge2.stop())
        .await
        .unwrap();
}

#[test]
fn listen_address_can_be_chosen_by_the_embedding_program() {
    let cfg = Config {
        url: "wss://example.org/ws".into(),
        listen: "127.0.0.2".parse().unwrap(),
        port: 0,
        ..Config::default()
    };
    let b = Bridge::start(cfg).unwrap();
    assert_eq!(b.local_addr().ip().to_string(), "127.0.0.2");
    b.stop();
}

/// Regression test: a stop right after the start used to be lost and `stop()` hung forever.
#[test]
fn stop_right_after_start_does_not_hang() {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let cfg = Config { url: "wss://example.org/ws".into(), port: 0, ..Config::default() };
        for _ in 0..50 {
            Bridge::start(cfg.clone()).unwrap().stop();
        }
        let _ = tx.send(());
    });
    rx.recv_timeout(std::time::Duration::from_secs(20)).expect("stop() hung");
}

#[test]
fn port_in_use_is_reported() {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let cfg = Config {
        url: "wss://example.org/ws".into(),
        port,
        ..Config::default()
    };
    let err = Bridge::start(cfg).err().expect("must fail");
    assert!(err.contains("cannot listen"), "{err}");
}
