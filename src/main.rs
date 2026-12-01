//! tanaki binary: configuration from the environment, file watching, HTTP serving.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tanaki::{api, db, scan, util, watch};

const DEFAULT_BIND: &str = "0.0.0.0:25600";

fn env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.is_empty())
}

fn fail(msg: &str) -> ! {
    eprintln!("error: {msg}");
    std::process::exit(2)
}

/// `tanaki healthcheck`: exit 0 when the server on `TANAKI_BIND` answers HTTP.
/// For container health checks, where the image has no curl.
fn healthcheck() -> ! {
    use std::io::{Read, Write};
    let bind = env("TANAKI_BIND").unwrap_or_else(|| DEFAULT_BIND.into());
    // A wildcard bind answers on loopback; a specific address only on itself.
    let target = match bind.parse::<SocketAddr>() {
        Ok(a) if a.ip().is_unspecified() => {
            let lo = if a.is_ipv4() { IpAddr::V4(Ipv4Addr::LOCALHOST) } else { IpAddr::V6(Ipv6Addr::LOCALHOST) };
            SocketAddr::new(lo, a.port()).to_string()
        }
        _ => bind,
    };
    let ok = std::net::TcpStream::connect(target).is_ok_and(|mut s| {
        let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
        let mut head = [0u8; 12];
        s.write_all(b"GET /api/v1/libraries HTTP/1.0\r\n\r\n").is_ok()
            && s.read_exact(&mut head).is_ok()
            && (head.ends_with(b" 200") || head.ends_with(b" 401"))
    });
    std::process::exit(if ok { 0 } else { 1 })
}

/// Percent-encodes everything but RFC 3986 unreserved characters, for a query value.
fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// `tanaki connect`: prints a `mangaki://add-server` link and its QR code. Scanning it
/// with the iPhone camera opens Mangaki with the server form filled in.
fn connect() -> ! {
    use qrcode::render::unicode::Dense1x2;
    let url = env("TANAKI_PUBLIC_URL").unwrap_or_else(|| {
        fail("TANAKI_PUBLIC_URL is required: the address phones reach tanaki at, e.g. http://192.168.0.5:25600")
    });
    let user = env("TANAKI_USER").unwrap_or_else(|| fail("TANAKI_USER is required"));
    let password = env("TANAKI_PASSWORD").unwrap_or_else(|| fail("TANAKI_PASSWORD is required"));
    let name = env("TANAKI_LIBRARY_NAME").unwrap_or_else(|| "tanaki".into());
    let link = format!(
        "mangaki://add-server?url={}&user={}&password={}&name={}",
        encode(&url),
        encode(&user),
        encode(&password),
        encode(&name)
    );
    let code = qrcode::QrCode::new(link.as_bytes()).unwrap_or_else(|e| fail(&format!("QR code: {e}")));
    // Dark modules as spaces on a light quiet zone: scans from dark and light terminals alike.
    let art = code.render::<Dense1x2>().dark_color(Dense1x2::Dark).light_color(Dense1x2::Light).build();
    println!("{art}\n\nScan with the iPhone camera, or open this link on the phone:\n{link}");
    std::process::exit(0)
}

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("healthcheck") => healthcheck(),
        Some("connect") => connect(),
        _ => {}
    }
    let root = env("TANAKI_LIBRARY").unwrap_or_else(|| fail("TANAKI_LIBRARY is required"));
    let root = std::fs::canonicalize(&root).unwrap_or_else(|e| fail(&format!("library {root}: {e}")));
    let data = PathBuf::from(env("TANAKI_DATA").unwrap_or_else(|| "data".into()));
    let bind = env("TANAKI_BIND").unwrap_or_else(|| DEFAULT_BIND.into());
    let user = env("TANAKI_USER").unwrap_or_else(|| fail("TANAKI_USER is required"));
    let password = env("TANAKI_PASSWORD").unwrap_or_else(|| fail("TANAKI_PASSWORD is required"));
    let name = env("TANAKI_LIBRARY_NAME")
        .or_else(|| root.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "Library".into());

    std::fs::create_dir_all(&data).unwrap_or_else(|e| fail(&format!("data dir {}: {e}", data.display())));
    let db_path = data.join("tanaki.db");
    db::open_writer(&db_path).unwrap_or_else(|e| fail(&format!("database {}: {e}", db_path.display())));

    let lib = Arc::new(scan::Library { id: util::stable_id(&root.to_string_lossy()), name, root: root.clone() });
    let scanner = scan::Scanner::new(lib.clone(), db_path.clone());
    scanner.trigger();
    let _watcher = watch::watch(&root, scanner.clone(), Duration::from_secs(2), Duration::from_secs(30))
        .map_err(|e| eprintln!("warn: file watching disabled: {e}"));

    let app = api::App::new(db::Pool::new(db_path), lib, scanner, &user, &password);
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap_or_else(|e| fail(&e.to_string()));
    rt.block_on(async {
        let listener =
            tokio::net::TcpListener::bind(&bind).await.unwrap_or_else(|e| fail(&format!("bind {bind}: {e}")));
        eprintln!("info: serving {} on {bind}", app.lib.root.display());
        let shutdown = async {
            let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = async { match term.as_mut() { Some(t) => { t.recv().await; } None => std::future::pending().await } } => {}
            }
        };
        if let Err(e) = api::serve(listener, api::router(app), shutdown).await {
            fail(&e.to_string());
        }
    });
}
