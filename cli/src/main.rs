use std::process::exit;
use std::sync::Arc;

use wsbridge_core::{bind, serve, Config, Ctl};

const HELP: &str = "wsbridge - local SOCKS5 proxy that tunnels through a wss:// bridge

USAGE: wsbridge --url wss://HOST/ws [options]

  --url URL        bridge URL (required)
  --port N         local port, bound to 127.0.0.1 only (default 1080)
  --sni HOST       optional: ask the bridge for this hostname instead of the one
                   Delta Chat sends in its SOCKS5 request
  --token TOKEN    optional: shared secret, only if the bridge requires one (k=)
  --relay ID       optional: relay id, only if the bridge uses RELAYS (relay=)
  --ports LIST     allowed destination ports (default 143,443,465,587,993)
  --buffer N       buffer size in bytes (default 4096)
  --ca-file FILE   extra trusted root certificate (PEM)
  --config FILE    read key=value settings from FILE (flags override)
  -v               log connections to stderr
";

fn main() {
    let mut cfg = Config::default();
    let mut args = std::env::args().skip(1).collect::<Vec<_>>().into_iter();
    let mut pending: Vec<(String, String)> = Vec::new();
    while let Some(a) = args.next() {
        let mut val = |name: &str| {
            args.next().unwrap_or_else(|| {
                eprintln!("{name} needs a value");
                exit(2)
            })
        };
        match a.as_str() {
            "-h" | "--help" => {
                print!("{HELP}");
                return;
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
                eprintln!("unknown option {other}\n\n{HELP}");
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
    if cfg.url.is_empty() {
        eprint!("--url is required\n\n{HELP}");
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
                eprintln!("cannot listen on 127.0.0.1:{}: {e}", cfg.port);
                return 1;
            }
        };
        eprintln!(
            "SOCKS5 proxy on 127.0.0.1:{} -> {}  (Delta Chat: socks5://127.0.0.1:{})",
            cfg.port, cfg.url, cfg.port
        );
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
