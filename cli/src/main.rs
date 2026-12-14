use std::net::IpAddr;
use std::process::exit;
use std::sync::Arc;

use wsbridge_core::{bind, serve, Config, Ctl};

const HELP_HEAD: &str = "wsbridge - local SOCKS5 proxy that tunnels through a wss:// bridge

USAGE: wsbridge --url wss://HOST/ws [options]

  --url URL        bridge URL (required)
  --port N         local port (default 1080)
";

#[cfg(feature = "custom-listen")]
const HELP_LISTEN: &str = "  --listen ADDR    local IP address to listen on (default 127.0.0.1;
                   0.0.0.0 = all interfaces). The proxy has no authentication!
";
#[cfg(not(feature = "custom-listen"))]
const HELP_LISTEN: &str = "                   (the proxy listens on 127.0.0.1 only)
";

const HELP_TAIL: &str = "  --sni HOST       optional: ask the bridge for this hostname instead of the one
                   Delta Chat sends in its SOCKS5 request
  --token TOKEN    optional: shared secret, only if the bridge requires one (k=)
  --relay ID       optional: relay id, only if the bridge uses RELAYS (relay=)
  --ports LIST     allowed destination ports (default 143,443,465,587,993)
  --buffer N       buffer size in bytes (default 4096)
  --ca-file FILE   extra trusted root certificate (PEM)
  --config FILE    read key=value settings from FILE (flags override)
  -v               log connections to stderr
";

fn help() -> String {
    format!("{HELP_HEAD}{HELP_LISTEN}{HELP_TAIL}")
}

fn hostport(ip: IpAddr, port: u16) -> String {
    match ip {
        IpAddr::V4(a) => format!("{a}:{port}"),
        IpAddr::V6(a) => format!("[{a}]:{port}"),
    }
}

fn main() {
    let mut cfg = Config::default();
    let mut args = std::env::args().skip(1).collect::<Vec<_>>().into_iter();
    let mut pending: Vec<(String, String)> = Vec::new();
    #[allow(unused_mut)]
    let mut listen: Option<IpAddr> = None;
    while let Some(a) = args.next() {
        let mut val = |name: &str| {
            args.next().unwrap_or_else(|| {
                eprintln!("{name} needs a value");
                exit(2)
            })
        };
        match a.as_str() {
            "-h" | "--help" => {
                print!("{}", help());
                return;
            }
            #[cfg(feature = "custom-listen")]
            "--listen" => {
                let v = val("--listen");
                listen = Some(v.parse::<IpAddr>().unwrap_or_else(|_| {
                    eprintln!("--listen needs an IP address such as 127.0.0.1, 0.0.0.0 or ::1, got {v:?}");
                    exit(2)
                }));
            }
            "-v" | "--verbose" => pending.push(("verbose".into(), "1".into())),
            "--config" => {
                let f = val("--config");
                let text = std::fs::read_to_string(&f).unwrap_or_else(|e| {
                    eprintln!("{f}: {e}");
                    exit(2)
                });
                cfg = Config::from_lines(&text).unwrap_or_else(|e| {
                    eprintln!("{f}: {e}");
                    exit(2)
                });
            }
            "--ca-file" => {
                let f = val("--ca-file");
                let pem = std::fs::read_to_string(&f).unwrap_or_else(|e| {
                    eprintln!("{f}: {e}");
                    exit(2)
                });
                pending.push(("ca_pem".into(), pem.replace('\n', "\\n")));
            }
            "--url" | "--token" | "--relay" | "--sni" | "--port" | "--ports" | "--buffer" => {
                let v = val(&a);
                pending.push((a.trim_start_matches("--").into(), v));
            }
            other => {
                eprintln!("unknown option {other}\n\n{}", help());
                exit(2);
            }
        }
    }
    for (k, v) in pending {
        if let Err(e) = cfg.set(&k, &v) {
            eprintln!("{e}");
            exit(2);
        }
    }
    if let Some(a) = listen {
        cfg.listen = a;
    }
    if cfg.url.is_empty() {
        eprint!("--url is required\n\n{}", help());
        exit(2);
    }
    if let Err(e) = cfg.endpoint() {
        eprintln!("{e}");
        exit(2);
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let code = rt.block_on(async {
        let listener = match bind(&cfg).await {
            Ok(l) => l,
            Err(e) => {
                eprintln!("cannot listen on {}: {e}", hostport(cfg.listen, cfg.port));
                return 1;
            }
        };
        eprintln!("SOCKS5 proxy on {} -> {}", hostport(cfg.listen, cfg.port), cfg.url);
        if cfg.listen.is_loopback() {
            eprintln!("Delta Chat: socks5://{}", hostport(cfg.listen, cfg.port));
        } else {
            eprintln!("WARNING: listening on {} - anyone who can reach this port can use the", cfg.listen);
            eprintln!("         proxy (no authentication). Do not expose it to the internet.");
            eprintln!("Delta Chat: socks5://<address of this machine>:{}", cfg.port);
        }
        let ctl: Arc<Ctl> = Ctl::new(cfg.verbose);
        let ctl2 = ctl.clone();
        tokio::spawn(async move {
            let _ = tokio::signal::ctrl_c().await;
            ctl2.stop();
        });
        match serve(listener, cfg, ctl).await {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("{e}");
                1
            }
        }
    });
    exit(code);
}
