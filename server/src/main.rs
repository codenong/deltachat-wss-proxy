use std::collections::HashMap;
use std::net::SocketAddr;
use std::process::exit;

use tokio::net::TcpListener;
use tokio::sync::watch;
use wsbridge_server::{serve, Config};

const HELP: &str = "wsbridge-server - WebSocket -> TCP bridge for wsbridge clients (run it behind nginx)

USAGE: wsbridge-server --allow-hosts NAME[,NAME...] [options]

  --allow-hosts LIST  names the bridge may connect to: exact names, *.suffix, or *
  --allow-any         same as --allow-hosts '*' (private/loopback addresses stay blocked)
  --map NAME=ADDR     connect to ADDR when a client asks for NAME (repeatable); the name is
                      allowed automatically. Use it for a relay on the same machine:
                      --map chat.example.org=127.0.0.1
  --ports LIST        allowed destination ports (default 143,443,465,587,993)
  --listen ADDR:PORT  where nginx connects (default 127.0.0.1:8080). Keep it on loopback:
                      this port speaks plain HTTP and has no TLS.
  --token TOKEN       optional: clients must send k=<TOKEN>
  --path PATH         endpoint path (default /ws)
  --max-conns N       open tunnels at the same time (default 256)
  -v                  log connections to stderr
";

fn die(msg: &str) -> ! {
    eprintln!("{msg}");
    exit(2)
}

fn main() {
    let mut cfg = Config::default();
    let mut listen: SocketAddr = "127.0.0.1:8080".parse().unwrap();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut val = |n: &str| args.next().unwrap_or_else(|| die(&format!("{n} needs a value")));
        match a.as_str() {
            "-h" | "--help" => {
                print!("{HELP}");
                return;
            }
            "-v" | "--verbose" => cfg.verbose = true,
            "--allow-any" => cfg.allow_hosts.push("*".into()),
            "--allow-hosts" => cfg.allow_hosts.extend(
                val(&a).split(',').map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty()),
            ),
            "--map" => {
                let v = val(&a);
                let (n, addr) = v.split_once('=').unwrap_or_else(|| die("--map needs NAME=ADDR"));
                cfg.map.insert(n.trim().to_ascii_lowercase(), addr.trim().to_string());
            }
            "--ports" => {
                cfg.ports = val(&a)
                    .split(',')
                    .map(|s| s.trim().parse::<u16>().unwrap_or_else(|_| die("--ports: bad number")))
                    .collect()
            }
            "--listen" => listen = val(&a).parse().unwrap_or_else(|_| die("--listen needs ADDR:PORT")),
            "--token" => cfg.token = val(&a),
            "--path" => {
                cfg.path = val(&a);
                if !cfg.path.starts_with('/') {
                    die("--path must start with /");
                }
            }
            "--max-conns" => cfg.max_conns = val(&a).parse().unwrap_or_else(|_| die("--max-conns: bad number")),
            other => die(&format!("unknown option {other}\n\n{HELP}")),
        }
    }
    if cfg.allow_hosts.is_empty() && cfg.map.is_empty() {
        die(&format!(
            "refusing to start without a rule for which hosts to reach.\nUse --allow-hosts, --map or --allow-any.\n\n{HELP}"
        ));
    }
    let _: &HashMap<String, String> = &cfg.map;

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
    let code = rt.block_on(async move {
        let listener = match TcpListener::bind(listen).await {
            Ok(l) => l,
            Err(e) => {
                eprintln!("cannot listen on {listen}: {e}");
                return 1;
            }
        };
        eprintln!("wsbridge-server on {listen}, path {}, ports {:?}", cfg.path, cfg.ports);
        if !listen.ip().is_loopback() {
            eprintln!("WARNING: {listen} is not a loopback address. This port has no TLS and no protection;");
            eprintln!("         put nginx in front of it and keep it on 127.0.0.1.");
        }
        let (tx, rx) = watch::channel(false);
        tokio::spawn(async move {
            #[cfg(unix)]
            {
                let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("signal");
                tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = term.recv() => {} }
            }
            #[cfg(not(unix))]
            let _ = tokio::signal::ctrl_c().await;
            let _ = tx.send(true);
        });
        match serve(listener, cfg, rx).await {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("{e}");
                1
            }
        }
    });
    exit(code);
}
