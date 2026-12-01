//! Library scanner: walks `<root>/<series>/*.cbz`, rebuilds only series whose
//! files changed (name, size, mtime), and precomputes every API response.

use crate::cbz;
use crate::dto::*;
use crate::index::{self, Page};
use crate::meta::{self, ComicInfo, SeriesJson};
use crate::{db, thumb, util};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub struct Library {
    pub root: PathBuf,
    pub id: String,
    pub name: String,
}

/// Parsed per-book data kept in `books.info` so unchanged books are never reopened.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct BookInfo {
    title: Option<String>,
    number: Option<String>,
    summary: String,
    release_date: Option<String>,
    authors: Vec<AuthorDto>,
    links: Vec<WebLinkDto>,
    series: Option<String>,
    manga: Option<String>,
    language: Option<String>,
    pages_count: u32,
    error: Option<String>,
}

/// size, mtime, created, last_modified, info JSON, page index of a stored book.
type StoredBook = (u64, i64, i64, i64, String, Vec<u8>);

struct Book {
    id: String,
    file: String,
    stem: String,
    size: u64,
    mtime: i64,
    created: i64,
    last_modified: i64,
    info: BookInfo,
    number_sort: f32,
    /// The number came from ComicInfo or the file name, not from the position.
    numbered: bool,
    /// The file was (re)parsed in this scan.
    parsed: bool,
    /// `index::encode` of the pages.
    pages: Vec<u8>,
}

struct SeriesUpdate {
    id: String,
    dir: String,
    sort_key: String,
    search: String,
    created: i64,
    last_modified: i64,
    sig: String,
    dto: String,
    books: Vec<(Book, String)>,
    thumb: Option<Option<(String, String, Vec<u8>)>>,
}

#[derive(Debug, Default)]
pub struct ScanStats {
    pub series: usize,
    pub rebuilt: usize,
    pub books_parsed: usize,
    pub removed: usize,
}

/// Runs scans on a background thread; requests during a scan coalesce into one rerun.
pub struct Scanner {
    lib: Arc<Library>,
    db_path: PathBuf,
    running: AtomicBool,
    again: AtomicBool,
}

impl Scanner {
    pub fn new(lib: Arc<Library>, db_path: PathBuf) -> Arc<Self> {
        Arc::new(Self { lib, db_path, running: AtomicBool::new(false), again: AtomicBool::new(false) })
    }

    pub fn trigger(self: &Arc<Self>) {
        self.again.store(true, Ordering::SeqCst);
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        let s = self.clone();
        std::thread::spawn(move || {
            loop {
                if s.again.swap(false, Ordering::SeqCst) {
                    s.run_once();
                    continue;
                }
                s.running.store(false, Ordering::SeqCst);
                // A trigger may have arrived between the swap and the store.
                if !s.again.load(Ordering::SeqCst) || s.running.swap(true, Ordering::SeqCst) {
                    break;
                }
            }
        });
    }

    pub fn run_once(&self) {
        let t = Instant::now();
        match db::open_writer(&self.db_path).and_then(|mut c| scan_library(&self.lib, &mut c, &self.db_path)) {
            Ok(s) => eprintln!(
                "info: scan: {} series, {} rebuilt, {} books parsed, {} removed in {:.2?}",
                s.series,
                s.rebuilt,
                s.books_parsed,
                s.removed,
                t.elapsed()
            ),
            Err(e) => eprintln!("error: scan failed: {e}"),
        }
    }
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

pub fn mtime_of(m: &fs::Metadata) -> i64 {
    m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64)
}

fn ignored(name: &str) -> bool {
    name.starts_with('.') || name.to_lowercase().ends_with(".part") || name == "lost+found"
}

pub fn scan_library(lib: &Library, writer: &mut Connection, db_path: &Path) -> io::Result<ScanStats> {
    let mut dirs: Vec<String> = Vec::new();
    for entry in fs::read_dir(&lib.root)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else { continue };
        if !ignored(&name) && entry.path().is_dir() {
            dirs.push(name);
        }
    }
    let mut stats = ScanStats { series: dirs.len(), ..Default::default() };
    let next = AtomicUsize::new(0);
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8);
    let (tx, rx) = mpsc::sync_channel::<SeriesUpdate>(16);
    let ts = now();

    std::thread::scope(|scope| -> io::Result<()> {
        for _ in 0..workers {
            let tx = tx.clone();
            let (next, dirs) = (&next, &dirs);
            scope.spawn(move || {
                let Ok(conn) = Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else {
                    return;
                };
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(dir) = dirs.get(i) else { break };
                    match scan_series(lib, dir, &conn, ts) {
                        Ok(Some(u)) => {
                            if tx.send(u).is_err() {
                                break;
                            }
                        }
                        Ok(None) => {}
                        Err(e) => eprintln!("warn: scan: series {dir:?} skipped: {e}"),
                    }
                }
            });
        }
        drop(tx);
        let mut written: HashMap<String, String> = HashMap::new();
        for u in rx {
            if let Some(other) = written.get(&u.id) {
                // Two folders claim the same source; the next scan gives this one a path ID.
                eprintln!("warn: scan: {:?} has the same series.json source as {other:?}; skipped", u.dir);
                continue;
            }
            written.insert(u.id.clone(), u.dir.clone());
            stats.rebuilt += 1;
            stats.books_parsed += u.books.iter().filter(|(b, _)| b.parsed).count();
            write_series(writer, &u).map_err(io::Error::other)?;
        }
        Ok(())
    })?;

    let present: HashSet<&str> = dirs.iter().map(String::as_str).collect();
    let gone: Vec<String> = {
        let mut st = writer.prepare("SELECT id, dir FROM series").map_err(io::Error::other)?;
        st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(io::Error::other)?
            .filter_map(Result::ok)
            .filter(|(_, d)| !present.contains(d.as_str()))
            .map(|(id, _)| id)
            .collect()
    };
    let known: usize = writer.query_row("SELECT count(*) FROM series", [], |r| r.get(0)).map_err(io::Error::other)?;
    if !gone.is_empty() && gone.len() == known {
        // Every series vanishing at once is an unmounted or empty disk, not a deletion.
        return Err(io::Error::other(format!(
            "all {known} series are gone from {}; keeping the index (delete tanaki.db to reset it)",
            lib.root.display()
        )));
    }
    stats.removed = gone.len();
    let tx = writer.transaction().map_err(io::Error::other)?;
    for id in &gone {
        tx.execute("DELETE FROM books WHERE series_id = ?1", [id])
            .and_then(|_| tx.execute("DELETE FROM thumbs WHERE series_id = ?1", [id]))
            .and_then(|_| tx.execute("DELETE FROM series WHERE id = ?1", [id]))
            .map_err(io::Error::other)?;
    }
    tx.commit().map_err(io::Error::other)?;
    Ok(stats)
}

struct FileStat {
    name: String,
    size: u64,
    mtime: i64,
}

fn scan_series(lib: &Library, dir: &str, conn: &Connection, ts: i64) -> io::Result<Option<SeriesUpdate>> {
    let path = lib.root.join(dir);
    let mut cbzs = Vec::new();
    let (mut series_json, mut cover) = (None, None);
    for entry in fs::read_dir(&path)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else { continue };
        if ignored(&name) {
            continue;
        }
        // fs::metadata follows symlinks, unlike DirEntry::metadata.
        let Ok(m) = fs::metadata(entry.path()) else { continue };
        if !m.is_file() {
            continue;
        }
        let stat = FileStat { size: m.len(), mtime: mtime_of(&m), name };
        let lower = stat.name.to_lowercase();
        if lower.ends_with(".cbz") {
            cbzs.push(stat);
        } else if lower == "series.json" {
            series_json = Some(stat);
        } else if matches!(lower.as_str(), "cover.jpg" | "cover.jpeg" | "cover.png" | "cover.webp") {
            cover = Some(stat);
        }
    }
    cbzs.sort_by(|a, b| util::natural_cmp(&a.name, &b.name));

    let mut sig = format!("v{};", db::SCHEMA_VERSION);
    for f in cbzs.iter().chain(&series_json).chain(&cover) {
        // Writing to a String is infallible.
        let _ = write!(sig, "{}:{}:{};", f.name, f.size, f.mtime);
    }
    let old_sig: Option<String> = conn
        .query_row("SELECT sig FROM series WHERE dir = ?1", [dir], |r| r.get(0))
        .optional()
        .map_err(io::Error::other)?;
    if old_sig.as_deref() == Some(sig.as_str()) {
        return Ok(None);
    }

    let meta: SeriesJson = match &series_json {
        Some(f) => fs::read(path.join(&f.name))
            .map_err(|e| e.to_string())
            .and_then(|b| meta::parse_series_json(&b))
            .unwrap_or_else(|e| {
                eprintln!("warn: scan: {dir}/series.json ignored: {e}");
                SeriesJson::default()
            }),
        None => SeriesJson::default(),
    };
    let id = series_id(lib, dir, &meta, conn)?;
    let created: i64 = conn
        .query_row("SELECT created FROM series WHERE id = ?1", [&id], |r| r.get(0))
        .optional()
        .map_err(io::Error::other)?
        .unwrap_or(ts);

    let mut known: HashMap<String, StoredBook> = HashMap::new();
    let mut created_by_id: HashMap<String, i64> = HashMap::new();
    {
        let mut st = conn
            .prepare(
                "SELECT file, size, mtime, created, last_modified, info, pages, id FROM books WHERE series_id = ?1",
            )
            .map_err(io::Error::other)?;
        let rows = st
            .query_map([&id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(7)?,
                    (r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?),
                ))
            })
            .map_err(io::Error::other)?;
        for row in rows {
            let (file, book_id, v) = row.map_err(io::Error::other)?;
            created_by_id.insert(book_id, v.2);
            known.insert(file, v);
        }
    }

    let mut books = Vec::with_capacity(cbzs.len());
    for f in &cbzs {
        let file = format!("{dir}/{}", f.name);
        let stem = f.name[..f.name.len() - 4].to_string();
        let stored = known.remove(&file);
        let kept_created = stored.as_ref().map(|s| s.2);
        let reused = stored.and_then(|(size, mtime, created, lm, info, pages)| {
            if size != f.size || mtime != f.mtime {
                return None;
            }
            serde_json::from_str::<BookInfo>(&info).ok().map(|info| (created, lm, info, pages))
        });
        let (created, last_modified, info, parsed, pages) = match reused {
            Some((c, lm, info, pages)) => (c, lm, info, false, pages),
            None => {
                let (info, pages) = parse_book(&lib.root.join(&file));
                (kept_created.unwrap_or(ts), ts, info, true, index::encode(&pages))
            }
        };
        let number = info
            .number
            .as_deref()
            .and_then(|n| n.parse::<f32>().ok())
            .or_else(|| util::number_from_name(&stem))
            .filter(|n| n.is_finite());
        books.push(Book {
            id: String::new(),
            file,
            stem,
            size: f.size,
            mtime: f.mtime,
            created,
            last_modified,
            info,
            number_sort: number.unwrap_or(f32::INFINITY),
            numbered: number.is_some(),
            parsed,
            pages,
        });
    }
    // Numbered books by number, then unnumbered ones in file order after the highest number,
    // so an extra never takes a number a real chapter has or will get.
    books.sort_by(|a, b| a.number_sort.total_cmp(&b.number_sort).then_with(|| util::natural_cmp(&a.file, &b.file)));
    let max = books.iter().filter(|b| b.numbered).map(|b| b.number_sort.floor()).fold(0.0, f32::max);
    let mut extra = 0.0;
    for b in books.iter_mut().filter(|b| !b.numbered) {
        extra += 1.0;
        b.number_sort = max + extra;
    }
    // A chapter keeps its ID across renames when its number is unique in the series.
    let mut seen: HashMap<String, usize> = HashMap::new();
    for b in books.iter().filter(|b| b.numbered) {
        *seen.entry(util::number_string(b.number_sort)).or_default() += 1;
    }
    for b in &mut books {
        let key = b.numbered.then(|| util::number_string(b.number_sort));
        b.id = match key {
            Some(k) if seen[&k] == 1 => util::stable_id(&format!("{id}#{k}")),
            _ => util::stable_id(&format!("{id}/{}", b.stem)),
        };
        if b.parsed
            && let Some(&c) = created_by_id.get(&b.id)
        {
            b.created = b.created.min(c);
        }
    }

    let first = books.first();
    let title =
        meta.title.clone().or_else(|| first.and_then(|b| b.info.series.clone())).unwrap_or_else(|| dir.to_string());
    let status = match meta.status.as_deref().map(str::to_lowercase).as_deref() {
        Some("completed") => "ENDED",
        Some("cancelled") => "ABANDONED",
        Some("hiatus") => "HIATUS",
        _ => "ONGOING",
    };
    let direction = match meta.reading_direction.as_deref() {
        Some(d @ ("LEFT_TO_RIGHT" | "RIGHT_TO_LEFT" | "VERTICAL" | "WEBTOON")) => d.to_string(),
        _ if meta.reading_mode.as_deref() == Some("webtoon") => "WEBTOON".into(),
        _ if first.is_some_and(|b| b.info.manga.as_deref() == Some("YesAndRightToLeft")) => "RIGHT_TO_LEFT".into(),
        _ => String::new(),
    };
    let mut authors: Vec<AuthorDto> = meta
        .authors
        .iter()
        .map(|p| AuthorDto { name: p.name.clone(), role: p.role.clone().unwrap_or_else(|| "writer".into()) })
        .collect();
    for a in books.iter().flat_map(|b| &b.info.authors) {
        if !authors.contains(a) {
            authors.push(a.clone());
        }
    }
    let release_date = match meta.year {
        Some(y) => util::iso_date(Some(y), None, None),
        None => books.iter().filter_map(|b| b.info.release_date.as_deref()).min().map(str::to_owned),
    };
    let summary_book = books.iter().find(|b| !b.info.summary.is_empty());
    let links = meta
        .source
        .as_ref()
        .and_then(|s| {
            let url = s.url.clone()?;
            Some(vec![WebLinkDto { label: s.id.clone().unwrap_or_else(|| "Source".into()), url }])
        })
        .unwrap_or_default();
    let kind = meta
        .kind
        .as_deref()
        .map(str::to_lowercase)
        .filter(|k| matches!(k.as_str(), "manga" | "manhwa" | "manhua" | "comic"));
    let (created_s, modified_s) = (util::iso_datetime(created), util::iso_datetime(ts));
    let file_modified = cbzs.iter().chain(&series_json).chain(&cover).map(|f| f.mtime).max().unwrap_or(created);
    let n = books.len() as u32;
    let series = SeriesDto {
        id: id.clone(),
        library_id: lib.id.clone(),
        name: dir.to_string(),
        url: dir.to_string(),
        created: created_s.clone(),
        last_modified: modified_s.clone(),
        file_last_modified: util::iso_datetime(file_modified),
        books_count: n,
        books_read_count: 0,
        books_unread_count: n,
        books_in_progress_count: 0,
        metadata: SeriesMetadataDto {
            status,
            status_lock: false,
            title_sort: title.clone(),
            title: title.clone(),
            title_lock: false,
            title_sort_lock: false,
            summary: meta.summary.clone().unwrap_or_default(),
            summary_lock: false,
            reading_direction: direction,
            reading_direction_lock: false,
            publisher: meta.publisher.clone().unwrap_or_default(),
            publisher_lock: false,
            age_rating: meta.age_rating,
            age_rating_lock: false,
            language: meta.language.clone().or_else(|| first.and_then(|b| b.info.language.clone())).unwrap_or_default(),
            language_lock: false,
            genres: meta.genres.clone(),
            genres_lock: false,
            tags: meta.tags.clone(),
            tags_lock: false,
            total_book_count: None,
            total_book_count_lock: false,
            sharing_labels: [],
            sharing_labels_lock: false,
            links,
            links_lock: false,
            alternate_titles: meta
                .alt_titles
                .iter()
                .map(|t| AlternateTitleDto { label: "Alternative".into(), title: t.clone() })
                .collect(),
            alternate_titles_lock: false,
            created: created_s.clone(),
            last_modified: modified_s.clone(),
            kind,
        },
        books_metadata: BookMetadataAggregationDto {
            authors,
            notable_entities: [],
            tags: [],
            release_date,
            summary: summary_book.map(|b| b.info.summary.clone()).unwrap_or_default(),
            summary_number: summary_book.map(book_number).unwrap_or_default(),
            created: created_s,
            last_modified: modified_s,
        },
        deleted: false,
        oneshot: false,
    };

    let thumb = series_thumb(lib, dir, &id, cover.as_ref(), books.first(), conn)?;
    let books: Vec<(Book, String)> = books
        .into_iter()
        .enumerate()
        .map(|(i, b)| {
            let dto = book_dto(lib, &b, &id, &title, i as u32 + 1);
            (b, dto)
        })
        .collect();
    let mut search = title.to_lowercase();
    for t in meta.alt_titles.iter().map(String::as_str).chain([dir]) {
        search.push('\n');
        search.push_str(&t.to_lowercase());
    }
    Ok(Some(SeriesUpdate {
        sort_key: title.to_lowercase(),
        id,
        dir: dir.to_string(),
        search,
        created,
        last_modified: ts,
        sig,
        dto: serde_json::to_string(&series).map_err(io::Error::other)?,
        books,
        thumb,
    }))
}

/// Hash of `series.json` `source` when present, so renaming the folder keeps the ID;
/// otherwise of the folder name. A source already owned by another existing folder
/// falls back to the folder name.
fn series_id(lib: &Library, dir: &str, meta: &SeriesJson, conn: &Connection) -> io::Result<String> {
    let by_dir = util::stable_id(dir);
    let Some(source) = meta.source.as_ref().and_then(|s| s.url.clone().or_else(|| s.id.clone())) else {
        return Ok(by_dir);
    };
    let id = util::stable_id(&format!("source:{source}"));
    let owner: Option<String> = conn
        .query_row("SELECT dir FROM series WHERE id = ?1", [&id], |r| r.get(0))
        .optional()
        .map_err(io::Error::other)?;
    match owner {
        Some(other) if other != dir && lib.root.join(&other).is_dir() => {
            eprintln!("warn: scan: {dir:?} and {other:?} share series.json source {source:?}; using the folder ID");
            Ok(by_dir)
        }
        _ => Ok(id),
    }
}

fn book_number(b: &Book) -> String {
    b.info.number.clone().unwrap_or_else(|| util::number_string(b.number_sort))
}

fn book_dto(lib: &Library, b: &Book, series_id: &str, series_title: &str, position: u32) -> String {
    let dto = BookDto {
        id: b.id.clone(),
        series_id: series_id.to_string(),
        series_title: series_title.to_string(),
        library_id: lib.id.clone(),
        name: b.stem.clone(),
        url: b.file.clone(),
        number: position,
        created: util::iso_datetime(b.created),
        last_modified: util::iso_datetime(b.last_modified),
        file_last_modified: util::iso_datetime(b.mtime),
        size_bytes: b.size,
        size: util::byte_size(b.size),
        media: MediaDto {
            status: if b.info.error.is_some() { "ERROR" } else { "READY" },
            media_type: "application/zip",
            pages_count: b.info.pages_count,
            comment: b.info.error.clone().unwrap_or_default(),
            epub_divina_compatible: false,
            epub_is_kepub: false,
            media_profile: "DIVINA",
        },
        metadata: BookMetadataDto {
            title: b.info.title.clone().unwrap_or_else(|| b.stem.clone()),
            title_lock: false,
            summary: b.info.summary.clone(),
            summary_lock: false,
            number: book_number(b),
            number_lock: false,
            number_sort: b.number_sort,
            number_sort_lock: false,
            release_date: b.info.release_date.clone(),
            release_date_lock: false,
            authors: b.info.authors.clone(),
            authors_lock: false,
            notable_entities: [],
            notable_entities_lock: false,
            tags: [],
            tags_lock: false,
            isbn: String::new(),
            isbn_lock: false,
            links: b.info.links.clone(),
            links_lock: false,
            created: util::iso_datetime(b.created),
            last_modified: util::iso_datetime(b.last_modified),
        },
        read_progress: None,
        deleted: false,
        file_hash: String::new(),
        oneshot: false,
    };
    serde_json::to_string(&dto).unwrap_or_default()
}

/// Opens a CBZ once: page index, ComicInfo, page dimensions.
fn parse_book(path: &Path) -> (BookInfo, Vec<Page>) {
    let mut info = BookInfo {
        title: None,
        number: None,
        summary: String::new(),
        release_date: None,
        authors: Vec::new(),
        links: Vec::new(),
        series: None,
        manga: None,
        language: None,
        pages_count: 0,
        error: None,
    };
    let parsed = cbz::read_cbz(path).and_then(|c| Ok((c, File::open(path)?)));
    let (archive, file) = match parsed {
        Ok(v) => v,
        Err(e) => {
            info.error = Some(format!("ERR_1002: {e}"));
            return (info, Vec::new());
        }
    };
    let ci: ComicInfo = archive.comic_info.as_deref().and_then(meta::parse_comic_info).unwrap_or_default();
    info.title = ci.title;
    info.number = ci.number;
    info.summary = ci.summary.unwrap_or_default();
    info.release_date = util::iso_date(ci.year, ci.month, ci.day);
    info.authors =
        ci.authors.into_iter().map(|p| AuthorDto { name: p.name, role: p.role.unwrap_or_default() }).collect();
    info.links = ci
        .web
        .map(|url| {
            let host = url.split("://").nth(1).unwrap_or(&url).split('/').next().unwrap_or_default().to_string();
            vec![WebLinkDto { label: host, url }]
        })
        .unwrap_or_default();
    info.series = ci.series;
    info.manga = ci.manga;
    info.language = ci.language_iso;
    info.pages_count = archive.pages.len() as u32;
    if archive.pages.is_empty() {
        info.error = Some("ERR_1001: no images in archive".into());
    }
    let dims: HashMap<u32, (u32, u32)> =
        ci.pages.iter().filter_map(|p| Some((p.image, (p.width?, p.height?)))).collect();
    let pages = archive
        .pages
        .into_iter()
        .enumerate()
        .map(|(i, entry)| {
            let wh = dims.get(&(i as u32)).copied().or_else(|| cbz::probe_dims(&file, &entry));
            Page { entry, width: wh.map(|d| d.0), height: wh.map(|d| d.1) }
        })
        .collect();
    (info, pages)
}

type ThumbChange = Option<Option<(String, String, Vec<u8>)>>;

/// None: keep the stored thumbnail. Some(None): delete it. Some(Some(..)): replace it.
fn series_thumb(
    lib: &Library,
    dir: &str,
    series_id: &str,
    cover: Option<&FileStat>,
    first: Option<&Book>,
    conn: &Connection,
) -> io::Result<ThumbChange> {
    let src = match (cover, first) {
        (Some(c), _) => format!("cover:{}:{}:{}", c.name, c.size, c.mtime),
        (None, Some(b)) if b.info.pages_count > 0 => format!("book:{}:{}:{}", b.file, b.size, b.mtime),
        _ => return Ok(Some(None)),
    };
    let stored: Option<String> = conn
        .query_row("SELECT src FROM thumbs WHERE series_id = ?1", [series_id], |r| r.get(0))
        .optional()
        .map_err(io::Error::other)?;
    if stored.as_deref() == Some(src.as_str()) {
        return Ok(None);
    }
    let image = match (cover, first) {
        (Some(c), _) => fs::read(lib.root.join(dir).join(&c.name)),
        (None, Some(b)) => first_page(lib, b),
        _ => unreachable!(),
    };
    let jpeg = image.map_err(|e| e.to_string()).and_then(|img| thumb::make_thumbnail(&img));
    Ok(Some(match jpeg {
        Ok(jpeg) => Some((src.clone(), format!("\"{}\"", util::stable_id(&src)), jpeg)),
        Err(e) => {
            eprintln!("warn: scan: {dir}: no thumbnail: {e}");
            None
        }
    }))
}

fn first_page(lib: &Library, b: &Book) -> io::Result<Vec<u8>> {
    let page = index::decode(&b.pages)
        .and_then(|p| p.into_iter().next())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no first page"))?;
    cbz::read_entry(&File::open(lib.root.join(&b.file))?, &page.entry)
}

fn write_series(conn: &mut Connection, u: &SeriesUpdate) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    // The folder's ID changed (its series.json source was added or edited): drop the old rows.
    for sql in [
        "DELETE FROM books WHERE series_id IN (SELECT id FROM series WHERE dir = ?1 AND id <> ?2)",
        "DELETE FROM thumbs WHERE series_id IN (SELECT id FROM series WHERE dir = ?1 AND id <> ?2)",
        "DELETE FROM series WHERE dir = ?1 AND id <> ?2",
    ] {
        tx.execute(sql, params![u.dir, u.id])?;
    }
    tx.execute(
        "INSERT INTO series(id, dir, sort_key, search, created, last_modified, sig, dto)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(id) DO UPDATE SET dir = ?2, sort_key = ?3, search = ?4, created = ?5,
           last_modified = ?6, sig = ?7, dto = ?8",
        params![u.id, u.dir, u.sort_key, u.search, u.created, u.last_modified, u.sig, u.dto],
    )?;
    let keep: HashSet<&str> = u.books.iter().map(|(b, _)| b.id.as_str()).collect();
    let stale: Vec<String> = tx
        .prepare("SELECT id FROM books WHERE series_id = ?1")?
        .query_map([&u.id], |r| r.get(0))?
        .filter_map(Result::ok)
        .filter(|id: &String| !keep.contains(id.as_str()))
        .collect();
    for id in &stale {
        tx.execute("DELETE FROM books WHERE id = ?1", [id])?;
    }
    let mut upsert = tx.prepare(
        "INSERT INTO books(id, series_id, file, size, mtime, created, last_modified, number_sort, info, dto, pages)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(id) DO UPDATE SET series_id = ?2, file = ?3, size = ?4, mtime = ?5, created = ?6,
           last_modified = ?7, number_sort = ?8, info = ?9, dto = ?10, pages = ?11",
    )?;
    for (b, dto) in &u.books {
        let info = serde_json::to_string(&b.info).unwrap_or_default();
        upsert.execute(params![
            b.id,
            u.id,
            b.file,
            b.size,
            b.mtime,
            b.created,
            b.last_modified,
            b.number_sort,
            info,
            dto,
            b.pages
        ])?;
    }
    drop(upsert);
    match &u.thumb {
        None => {}
        Some(None) => {
            tx.execute("DELETE FROM thumbs WHERE series_id = ?1", [&u.id])?;
        }
        Some(Some((src, etag, jpeg))) => {
            tx.execute(
                "INSERT OR REPLACE INTO thumbs(series_id, src, etag, jpeg) VALUES (?1, ?2, ?3, ?4)",
                params![u.id, src, etag, jpeg],
            )?;
        }
    }
    tx.commit()
}
