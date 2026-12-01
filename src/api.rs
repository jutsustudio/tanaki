//! Komga-compatible HTTP API. Responses are precomputed JSON read straight from SQLite.

use crate::cbz;
use crate::db::Pool;
use crate::dto::{library_json, page_json};
use crate::index;
use crate::scan::{self, Library, Scanner};
use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::server::graceful::GracefulShutdown;
use rusqlite::OptionalExtension;
use rusqlite::types::Value;
use std::collections::HashMap;
use std::fs::File;
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;

pub struct App {
    pub pool: Arc<Pool>,
    pub lib: Arc<Library>,
    pub scanner: Arc<Scanner>,
    /// Expected `Authorization: Basic <this>` credential.
    basic: String,
    limiter: Limiter,
}

impl App {
    pub fn new(pool: Arc<Pool>, lib: Arc<Library>, scanner: Arc<Scanner>, user: &str, password: &str) -> Arc<Self> {
        let basic = base64(format!("{user}:{password}").as_bytes());
        Arc::new(Self { pool, lib, scanner, basic, limiter: Limiter::default() })
    }
}

type S = State<Arc<App>>;

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/api/v1/libraries", get(libraries))
        .route("/api/v1/libraries/{id}", get(library))
        .route("/api/v1/libraries/{id}/scan", post(scan))
        .route("/api/v1/series", get(series_list))
        .route("/api/v1/series/{id}", get(series_one))
        .route("/api/v1/series/{id}/thumbnail", get(series_thumbnail))
        .route("/api/v1/series/{id}/books", get(series_books))
        .route("/api/v1/books/{id}", get(book_one))
        .route("/api/v1/books/{id}/pages", get(book_pages))
        .route("/api/v1/books/{id}/pages/{n}", get(book_page))
        .fallback(|| async { StatusCode::NOT_FOUND })
        .layer(middleware::from_fn_with_state(app.clone(), auth))
        .layer(middleware::map_response(revalidate))
        .with_state(app)
}

/// A client that has not sent its request headers within this is dropped.
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);
/// Open connections beyond this wait in the listen backlog.
const MAX_CONNECTIONS: usize = 1024;

/// Serves `router` over HTTP/1.1 until `shutdown` completes, then lets open requests
/// finish for up to 10 s. Unlike `axum::serve`, it times out slow or idle clients
/// and caps open connections, so a few sockets cannot exhaust the server.
pub async fn serve(listener: TcpListener, router: Router, shutdown: impl Future<Output = ()>) -> io::Result<()> {
    let mut http = hyper::server::conn::http1::Builder::new();
    http.timer(TokioTimer::new()).header_read_timeout(HEADER_TIMEOUT);
    let graceful = GracefulShutdown::new();
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    tokio::pin!(shutdown);
    loop {
        let accepted = tokio::select! {
            r = async { (slots.clone().acquire_owned().await, listener.accept().await) } => r,
            _ = &mut shutdown => break,
        };
        let (permit, (stream, addr)) = match accepted {
            (Ok(p), Ok(v)) => (p, v),
            (_, Err(e)) => {
                // EMFILE and friends: back off instead of spinning.
                eprintln!("warn: accept: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
            (Err(e), _) => return Err(io::Error::other(e)),
        };
        let _ = stream.set_nodelay(true);
        let router = router.clone();
        let svc = hyper::service::service_fn(move |mut req: Request<hyper::body::Incoming>| {
            req.extensions_mut().insert(ConnectInfo(addr));
            tower_service::Service::call(&mut router.clone(), req)
        });
        let conn = graceful.watch(http.serve_connection(TokioIo::new(stream), svc));
        tokio::spawn(async move {
            let _ = conn.await;
            drop(permit);
        });
    }
    drop(listener);
    tokio::select! {
        _ = graceful.shutdown() => {}
        _ = tokio::time::sleep(Duration::from_secs(10)) => eprintln!("warn: shutdown: closing open connections"),
    }
    Ok(())
}

/// Komga's `cachePrivate` for everything under `/api`: clients keep responses but
/// revalidate each use; the ETag on images makes that a 304.
async fn revalidate(mut r: Response) -> Response {
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=0, must-revalidate"));
    r
}

/// Standard base64 with padding, for the expected Basic credential.
pub fn base64(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for c in input.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= c.len() { T[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

const MAX_FAILURES: usize = 10;
const LOCKOUT: Duration = Duration::from_secs(60);
/// Above this many tracked addresses, expired entries are dropped.
const PRUNE_AT: usize = 4096;

/// Failed logins per client address: `MAX_FAILURES` different wrong credentials within
/// `LOCKOUT` lock that address out for `LOCKOUT`. A repeated wrong credential counts
/// once: a device with an old saved password retries it on every request, and must not
/// lock out the right password from the same address, while guessing still gets locked
/// out. IPv6 clients are grouped by /64, since one host usually owns a whole /64.
#[derive(Default)]
struct Limiter {
    failures: Mutex<HashMap<IpAddr, Failures>>,
    /// Entries in `failures`, so the common no-failure case skips the lock.
    tracked: AtomicUsize,
    /// Keys the hashes of wrong credentials per process, so wrong passwords are not
    /// kept in memory and colliding ones cannot be computed in advance.
    hasher: RandomState,
}

/// Hashes of the different wrong credentials an address sent since `since`.
struct Failures {
    seen: Vec<u64>,
    since: Instant,
}

impl Limiter {
    fn key(ip: IpAddr) -> IpAddr {
        match ip.to_canonical() {
            IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from_bits(v6.to_bits() & !0u128 << 64)),
            v4 => v4,
        }
    }

    /// Seconds until `ip` may try again, while it is locked out.
    fn locked(&self, ip: IpAddr) -> Option<u64> {
        if self.tracked.load(Ordering::Relaxed) == 0 {
            return None;
        }
        let map = self.failures.lock().unwrap();
        let f = map.get(&Self::key(ip))?;
        let left = LOCKOUT.checked_sub(f.since.elapsed()).filter(|_| f.seen.len() >= MAX_FAILURES)?;
        Some(left.as_secs() + 1)
    }

    /// Records that `ip` sent the wrong credential `cred`.
    fn failed(&self, ip: IpAddr, cred: &[u8]) {
        let hash = self.hasher.hash_one(cred);
        let mut map = self.failures.lock().unwrap();
        if map.len() >= PRUNE_AT {
            map.retain(|_, f| f.since.elapsed() < LOCKOUT);
        }
        let now = Instant::now();
        let f = map.entry(Self::key(ip)).or_insert_with(|| Failures { seen: Vec::new(), since: now });
        if f.since.elapsed() >= LOCKOUT {
            *f = Failures { seen: Vec::new(), since: now };
        }
        if !f.seen.contains(&hash) {
            f.seen.push(hash);
            if f.seen.len() == MAX_FAILURES {
                // The lockout runs from the last allowed failure.
                f.since = now;
                eprintln!(
                    "warn: auth: {ip} locked out for {}s after {MAX_FAILURES} different wrong passwords",
                    LOCKOUT.as_secs()
                );
            }
        }
        self.tracked.store(map.len(), Ordering::Relaxed);
    }

    fn succeeded(&self, ip: IpAddr) {
        if self.tracked.load(Ordering::Relaxed) == 0 {
            return;
        }
        let mut map = self.failures.lock().unwrap();
        map.remove(&Self::key(ip));
        self.tracked.store(map.len(), Ordering::Relaxed);
    }
}

async fn auth(State(app): S, req: Request, next: Next) -> Response {
    let ip = req.extensions().get::<ConnectInfo<SocketAddr>>().map_or(IpAddr::from([0, 0, 0, 0]), |c| c.0.ip());
    if let Some(secs) = app.limiter.locked(ip) {
        return (StatusCode::TOO_MANY_REQUESTS, [(header::RETRY_AFTER, secs.to_string())]).into_response();
    }
    let sent = req.headers().get(header::AUTHORIZATION);
    let given = sent
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("basic"))
        .map(|(_, cred)| cred.trim().as_bytes())
        .unwrap_or_default();
    let want = app.basic.as_bytes();
    // Constant-time over the expected length so timing does not leak a matching prefix.
    let diff = want
        .iter()
        .enumerate()
        .fold(given.len() ^ want.len(), |d, (i, b)| d | (*b ^ given.get(i).copied().unwrap_or(0)) as usize);
    if diff == 0 {
        app.limiter.succeeded(ip);
        return next.run(req).await;
    }
    // Only a wrong password counts; clients first ask without credentials to get the challenge.
    if sent.is_some() {
        app.limiter.failed(ip, given);
    }
    (StatusCode::UNAUTHORIZED, [(header::WWW_AUTHENTICATE, "Basic realm=\"tanaki\"")]).into_response()
}

fn json(body: String) -> Response {
    ([(header::CONTENT_TYPE, "application/json")], body).into_response()
}

fn db_error(e: io::Error) -> Response {
    eprintln!("error: db: {e}");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

fn found(r: io::Result<Option<String>>) -> Response {
    match r {
        Ok(Some(body)) => json(body),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => db_error(e),
    }
}

/// The single-column, single-row lookup most handlers do.
async fn lookup<T: rusqlite::types::FromSql + Send + 'static>(
    app: &App,
    sql: &'static str,
    id: String,
) -> io::Result<Option<T>> {
    app.pool.run(move |c| c.prepare_cached(sql)?.query_row([&id], |r| r.get(0)).optional()).await
}

/// Spring `Pageable` from the query: page, size (default 20, max 2000), unpaged, sort.
struct Paging {
    page: u32,
    size: u32,
    unpaged: bool,
    sort: Option<(String, bool)>,
}

fn paging(q: &[(String, String)]) -> Paging {
    let get = |k: &str| q.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str());
    let size = get("size").and_then(|v| v.parse::<i64>().ok()).filter(|s| *s >= 1).map_or(20, |s| s.min(2000));
    Paging {
        page: get("page").and_then(|v| v.parse::<i64>().ok()).map_or(0, |p| p.clamp(0, u32::MAX as i64)) as u32,
        size: size as u32,
        unpaged: get("unpaged") == Some("true"),
        sort: get("sort").map(|s| {
            let (field, dir) = s.split_once(',').unwrap_or((s, "asc"));
            (field.to_string(), dir.trim().eq_ignore_ascii_case("desc"))
        }),
    }
}

/// Runs a count query and a page query, wrapping the rows in the Spring envelope.
async fn paged(app: &App, p: Paging, count_sql: String, rows_sql: String, args: Vec<Value>) -> Response {
    let (limit, offset) = if p.unpaged { (-1, 0) } else { (p.size as i64, p.page as i64 * p.size as i64) };
    let r = app
        .pool
        .run(move |c| {
            let total: u64 =
                c.prepare_cached(&count_sql)?.query_row(rusqlite::params_from_iter(&args), |r| r.get(0))?;
            let all = args.iter().cloned().chain([Value::Integer(limit), Value::Integer(offset)]);
            let items = c
                .prepare_cached(&rows_sql)?
                .query_map(rusqlite::params_from_iter(all), |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok((total, items))
        })
        .await;
    match r {
        Ok((total, items)) => {
            let (page, size) = if p.unpaged { (0, items.len() as u32) } else { (p.page, p.size) };
            json(page_json(&items, page, size, total, p.sort.is_some()))
        }
        Err(e) => db_error(e),
    }
}

async fn libraries(State(app): S) -> Response {
    json(format!("[{}]", library_json(&app.lib.id, &app.lib.name)))
}

async fn library(State(app): S, Path(id): Path<String>) -> Response {
    if id != app.lib.id {
        return StatusCode::NOT_FOUND.into_response();
    }
    json(library_json(&app.lib.id, &app.lib.name))
}

async fn scan(State(app): S, Path(id): Path<String>) -> StatusCode {
    if id != app.lib.id {
        return StatusCode::NOT_FOUND;
    }
    app.scanner.trigger();
    StatusCode::ACCEPTED
}

async fn series_list(State(app): S, Query(q): Query<Vec<(String, String)>>) -> Response {
    let p = paging(&q);
    let (col, desc) = match &p.sort {
        Some((f, desc)) => (
            match f.as_str() {
                "created" | "createdDate" => "created",
                "lastModified" | "lastModifiedDate" => "last_modified",
                _ => "sort_key",
            },
            *desc,
        ),
        None => ("sort_key", false),
    };
    let dir = if desc { "DESC" } else { "ASC" };
    let search = q.iter().find(|(k, _)| k == "search").map(|(_, v)| v.trim().to_lowercase()).filter(|s| !s.is_empty());
    let filter = if search.is_some() { "WHERE instr(search, ?1) > 0" } else { "" };
    let n = if search.is_some() { 2 } else { 1 };
    let rows = format!("SELECT dto FROM series {filter} ORDER BY {col} {dir}, id {dir} LIMIT ?{n} OFFSET ?{}", n + 1);
    let count = format!("SELECT count(*) FROM series {filter}");
    paged(&app, p, count, rows, search.map(Value::Text).into_iter().collect()).await
}

async fn series_one(State(app): S, Path(id): Path<String>) -> Response {
    found(lookup(&app, "SELECT dto FROM series WHERE id = ?1", id).await)
}

async fn series_books(State(app): S, Path(id): Path<String>, Query(q): Query<Vec<(String, String)>>) -> Response {
    let p = paging(&q);
    let dir = if p.sort.as_ref().is_some_and(|s| s.1) { "DESC" } else { "ASC" };
    let rows =
        format!("SELECT dto FROM books WHERE series_id = ?1 ORDER BY number_sort {dir}, file {dir} LIMIT ?2 OFFSET ?3");
    paged(&app, p, "SELECT count(*) FROM books WHERE series_id = ?1".into(), rows, vec![Value::Text(id)]).await
}

async fn book_one(State(app): S, Path(id): Path<String>) -> Response {
    found(lookup(&app, "SELECT dto FROM books WHERE id = ?1", id).await)
}

async fn book_pages(State(app): S, Path(id): Path<String>) -> Response {
    let blob = lookup::<Vec<u8>>(&app, "SELECT pages FROM books WHERE id = ?1", id).await;
    found(blob.map(|b| b.map(|b| index::pages_json(&index::decode(&b).unwrap_or_default()))))
}

fn not_modified(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == etag || t.trim() == "*"))
}

fn cached(etag: &str, mime: &str, body: Option<Vec<u8>>) -> Response {
    let mut r = match body {
        Some(b) => Response::new(Body::from(b)),
        None => {
            let mut r = Response::new(Body::empty());
            *r.status_mut() = StatusCode::NOT_MODIFIED;
            r
        }
    };
    let h = r.headers_mut();
    if let Ok(v) = HeaderValue::from_str(etag) {
        h.insert(header::ETAG, v);
    }
    if let Ok(v) = HeaderValue::from_str(mime) {
        h.insert(header::CONTENT_TYPE, v);
    }
    r
}

async fn series_thumbnail(State(app): S, Path(id): Path<String>, headers: HeaderMap) -> Response {
    let etag: String = match lookup(&app, "SELECT etag FROM thumbs WHERE series_id = ?1", id.clone()).await {
        Ok(Some(e)) => e,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(e) => return db_error(e),
    };
    if not_modified(&headers, &etag) {
        return cached(&etag, "image/jpeg", None);
    }
    match lookup(&app, "SELECT jpeg FROM thumbs WHERE series_id = ?1", id).await {
        Ok(Some(jpeg)) => cached(&etag, "image/jpeg", Some(jpeg)),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => db_error(e),
    }
}

async fn book_page(State(app): S, Path((id, n)): Path<(String, u32)>, headers: HeaderMap) -> Response {
    let key = id.clone();
    let row = app
        .pool
        .run(move |c| {
            c.prepare_cached("SELECT file, size, mtime, pages FROM books WHERE id = ?1")?
                .query_row([&key], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, u64>(1)?, r.get::<_, i64>(2)?, r.get(3)?))
                })
                .optional()
        })
        .await;
    let (file, size, mtime, blob): (String, u64, i64, Vec<u8>) = match row {
        Ok(Some(v)) => v,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(e) => return db_error(e),
    };
    let page = match index::decode(&blob).and_then(|p| p.into_iter().nth((n as usize).checked_sub(1)?)) {
        Some(p) => p.entry,
        None => return StatusCode::NOT_FOUND.into_response(),
    };
    let etag = format!("\"{id}-{n}-{mtime:x}-{size:x}\"");
    if not_modified(&headers, &etag) {
        return cached(&etag, page.mime, None);
    }
    let path = app.lib.root.join(&file);
    let mime = page.mime;
    let bytes = tokio::task::spawn_blocking(move || -> io::Result<Option<Vec<u8>>> {
        let f = File::open(path)?;
        // Offsets are only valid for the file the scan saw.
        let m = f.metadata()?;
        if m.len() != size || scan::mtime_of(&m) != mtime {
            return Ok(None);
        }
        cbz::read_entry(&f, &page).map(Some)
    })
    .await;
    match bytes {
        Ok(Ok(Some(b))) => cached(&etag, mime, Some(b)),
        Ok(Ok(None)) => {
            app.scanner.trigger();
            StatusCode::NOT_FOUND.into_response()
        }
        Ok(Err(e)) if e.kind() == io::ErrorKind::NotFound => StatusCode::NOT_FOUND.into_response(),
        Ok(Err(e)) => {
            eprintln!("error: page {id}/{n}: {e}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::base64;

    #[test]
    fn base64_rfc4648_vectors() {
        let cases =
            [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE=")];
        for (input, want) in cases {
            assert_eq!(base64(input.as_bytes()), want);
        }
    }
}
