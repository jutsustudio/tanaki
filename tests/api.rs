//! End-to-end contract tests for the Komga-compatible API: a fixture library is
//! written to disk, scanned once, and every endpoint is driven in-process.

use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use image::{DynamicImage, ImageFormat, RgbImage};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::io::{Cursor, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tanaki::api::{App, base64, router};
use tanaki::db::{Pool, open_writer};
use tanaki::scan::{Library, Scanner, scan_library};
use tower::ServiceExt;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const COMIC_INFO: &str = "<ComicInfo><Number>1</Number><Title>Ch 1</Title><Writer>Mira Okafor</Writer>\
<Penciller>Tomas Reyes</Penciller><Year>2018</Year><Month>3</Month><Day>4</Day>\
<Pages><Page Image=\"0\" ImageWidth=\"640\" ImageHeight=\"960\"/></Pages></ComicInfo>";

const SERIES_JSON: &str = r#"{"title":"Neon Koi","altTitles":["네온 잉어"],"summary":"S","status":"completed","type":"manhwa","readingMode":"webtoon","ageRating":16,"year":2018,"publisher":"Tide Press","language":"ko","authors":[{"name":"Mira Okafor","role":"writer"}],"genres":["Action"],"tags":["Dungeon"],"source":{"id":"my-shelf","url":"https://example.org/s"}}"#;

fn auth() -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(header::AUTHORIZATION, format!("Basic {}", base64(b"u:p")).parse().unwrap());
    h
}

async fn call(router: Router, method: Method, uri: &str, headers: HeaderMap) -> (StatusCode, HeaderMap, Bytes) {
    let mut req = Request::builder().method(method).uri(uri).body(Body::empty()).unwrap();
    *req.headers_mut() = headers;
    let resp = router.oneshot(req).await.unwrap();
    let (parts, body) = resp.into_parts();
    (parts.status, parts.headers, to_bytes(body, usize::MAX).await.unwrap())
}

async fn get_json(router: &Router, uri: &str) -> Value {
    let (status, _, body) = call(router.clone(), Method::GET, uri, auth()).await;
    assert_eq!(status, StatusCode::OK, "{uri}");
    serde_json::from_slice(&body).unwrap_or_else(|e| panic!("{uri}: {e}"))
}

fn png(w: u32, h: u32) -> Vec<u8> {
    let mut buf = Vec::new();
    DynamicImage::ImageRgb8(RgbImage::new(w, h)).write_to(&mut Cursor::new(&mut buf), ImageFormat::Png).unwrap();
    buf
}

fn cbz(entries: &[(&str, Vec<u8>)], deflated: bool) -> Vec<u8> {
    let mut w = ZipWriter::new(Cursor::new(Vec::new()));
    let method = if deflated { CompressionMethod::Deflated } else { CompressionMethod::Stored };
    let opts = SimpleFileOptions::default().compression_method(method);
    for (name, data) in entries {
        w.start_file(*name, opts).unwrap();
        w.write_all(data).unwrap();
    }
    w.finish().unwrap().into_inner()
}

fn write_library(root: &Path) {
    let koi = root.join("Neon Koi");
    fs::create_dir_all(&koi).unwrap();
    fs::write(koi.join("series.json"), SERIES_JSON).unwrap();
    let entries = vec![
        ("ComicInfo.xml", COMIC_INFO.as_bytes().to_vec()),
        ("p2.png", png(5, 7)),
        ("p1.png", png(3, 4)),
        ("p10.png", png(2, 2)),
    ];
    fs::write(koi.join("0001.cbz"), cbz(&entries, false)).unwrap();
    fs::write(koi.join("0010.5.cbz"), cbz(&[("a.png", png(4, 4))], true)).unwrap();
    fs::write(koi.join("0002.cbz"), cbz(&[("x.png", png(6, 6))], false)).unwrap();
    fs::write(koi.join(".0003.cbz.part"), b"partial").unwrap();
    fs::write(koi.join("notes.txt"), b"notes").unwrap();

    let hedgehog = root.join("Ёжик в тумане");
    fs::create_dir_all(&hedgehog).unwrap();
    fs::write(hedgehog.join("Глава 1.cbz"), cbz(&[("page.png", png(2, 3))], false)).unwrap();

    let broken = root.join("Broken");
    fs::create_dir_all(&broken).unwrap();
    fs::write(broken.join("0001.cbz"), b"not a zip").unwrap();

    let hidden = root.join(".hidden");
    fs::create_dir_all(&hidden).unwrap();
    fs::write(hidden.join("0001.cbz"), cbz(&[("h.png", png(2, 2))], false)).unwrap();
}

fn fixture(name: &str) -> (PathBuf, Arc<App>, Router) {
    let tmp = std::env::temp_dir().join(format!("tanaki-test-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    write_library(&tmp.join("lib"));
    let db_path = tmp.join("data/tanaki.db");
    fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    let mut writer = open_writer(&db_path).unwrap();
    let lib = Arc::new(Library { root: tmp.join("lib"), id: "lib1".into(), name: "Test".into() });
    scan_library(&lib, &mut writer, &db_path).unwrap();
    drop(writer);
    let app = App::new(Pool::new(db_path.clone()), lib.clone(), Scanner::new(lib, db_path), "u", "p");
    let router = router(app.clone());
    (tmp, app, router)
}

fn find_series<'a>(list: &'a Value, name: &str) -> &'a Value {
    list["content"].as_array().unwrap().iter().find(|s| s["name"] == name).unwrap_or_else(|| panic!("no series {name}"))
}

async fn series_id(router: &Router, name: &str) -> String {
    let list = get_json(router, "/api/v1/series").await;
    find_series(&list, name)["id"].as_str().unwrap().to_string()
}

async fn book_id(router: &Router, series_id: &str, name: &str) -> String {
    let list = get_json(router, &format!("/api/v1/series/{series_id}/books?sort=metadata.numberSort,asc")).await;
    list["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["name"] == name)
        .and_then(|b| b["id"].as_str())
        .unwrap_or_else(|| panic!("no book {name}"))
        .to_string()
}

fn assert_keys(v: &Value, want: &[&str]) {
    let got: BTreeSet<String> = v.as_object().expect("object").keys().cloned().collect();
    let want: BTreeSet<String> = want.iter().map(|s| (*s).to_string()).collect();
    assert_eq!(got, want);
}

fn walk(v: &Value, f: &mut impl FnMut(&str, &Value)) {
    match v {
        Value::Object(m) => {
            for (k, v) in m {
                f(k, v);
                walk(v, f);
            }
        }
        Value::Array(a) => a.iter().for_each(|v| walk(v, f)),
        _ => {}
    }
}

fn is_ts(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 20
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b'T'
        && b[13] == b':'
        && b[16] == b':'
        && b[19] == b'Z'
        && b.iter().enumerate().all(|(i, c)| matches!(i, 4 | 7 | 10 | 13 | 16 | 19) || c.is_ascii_digit())
}

fn is_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter().enumerate().all(|(i, c)| matches!(i, 4 | 7) || c.is_ascii_digit())
}

fn check_timestamps(v: &Value) {
    walk(v, &mut |k, v| {
        if matches!(k, "created" | "lastModified" | "fileLastModified") {
            let s = v.as_str().unwrap_or_default();
            assert!(is_ts(s), "{k} = {v}");
        }
        if k == "releaseDate" && !v.is_null() {
            let s = v.as_str().unwrap_or_default();
            assert!(is_date(s), "releaseDate = {v}");
        }
    });
}

fn scrub(v: &mut Value) {
    match v {
        Value::Object(m) => {
            for (k, v) in m {
                if matches!(k.as_str(), "created" | "lastModified" | "fileLastModified") {
                    *v = Value::String("<ts>".into());
                } else {
                    scrub(v);
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(scrub),
        _ => {}
    }
}

async fn check_golden(router: &Router, name: &str, uri: &str) {
    let (status, _, body) = call(router.clone(), Method::GET, uri, auth()).await;
    assert_eq!(status, StatusCode::OK, "{uri}");
    let mut v: Value = serde_json::from_slice(&body).unwrap();
    scrub(&mut v);
    let text = format!("{}\n", serde_json::to_string_pretty(&v).unwrap());
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden").join(format!("{name}.json"));
    if std::env::var("UPDATE_GOLDEN").as_deref() == Ok("1") {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
    } else {
        let want = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert_eq!(text, want, "{name} golden mismatch");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn auth_header_is_required() {
    let (tmp, _app, r) = fixture("auth");

    let (status, headers, _) = call(r.clone(), Method::GET, "/api/v1/libraries", HeaderMap::new()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(headers.contains_key(header::WWW_AUTHENTICATE));

    let mut wrong = HeaderMap::new();
    wrong.insert(header::AUTHORIZATION, format!("Basic {}", base64(b"u:x")).parse().unwrap());
    let (status, _, _) = call(r.clone(), Method::GET, "/api/v1/libraries", wrong).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let mut bearer = HeaderMap::new();
    bearer.insert(header::AUTHORIZATION, "Bearer x".parse().unwrap());
    let (status, _, _) = call(r.clone(), Method::GET, "/api/v1/libraries", bearer).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _, _) = call(r.clone(), Method::GET, "/api/v1/libraries", auth()).await;
    assert_eq!(status, StatusCode::OK);

    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test(flavor = "multi_thread")]
async fn shapes_match_komga() {
    let (tmp, _app, r) = fixture("shapes");

    let libraries = get_json(&r, "/api/v1/libraries").await;
    assert_keys(
        &libraries[0],
        &[
            "id",
            "name",
            "root",
            "importComicInfoBook",
            "importComicInfoSeries",
            "importComicInfoCollection",
            "importComicInfoReadList",
            "importComicInfoSeriesAppendVolume",
            "importEpubBook",
            "importEpubSeries",
            "importMylarSeries",
            "importLocalArtwork",
            "importBarcodeIsbn",
            "scanForceModifiedTime",
            "scanInterval",
            "scanOnStartup",
            "scanCbx",
            "scanPdf",
            "scanEpub",
            "scanDirectoryExclusions",
            "repairExtensions",
            "convertToCbz",
            "emptyTrashAfterScan",
            "seriesCover",
            "hashFiles",
            "hashPages",
            "hashKoreader",
            "analyzeDimensions",
            "oneshotsDirectory",
            "unavailable",
        ],
    );

    let page = get_json(&r, "/api/v1/series?size=1").await;
    assert_keys(
        &page,
        &[
            "content",
            "pageable",
            "last",
            "totalPages",
            "totalElements",
            "first",
            "size",
            "number",
            "sort",
            "numberOfElements",
            "empty",
        ],
    );

    let koi_id = series_id(&r, "Neon Koi").await;
    let series = get_json(&r, &format!("/api/v1/series/{koi_id}")).await;
    assert_keys(
        &series,
        &[
            "id",
            "libraryId",
            "name",
            "url",
            "created",
            "lastModified",
            "fileLastModified",
            "booksCount",
            "booksReadCount",
            "booksUnreadCount",
            "booksInProgressCount",
            "metadata",
            "booksMetadata",
            "deleted",
            "oneshot",
        ],
    );
    assert_keys(
        &series["metadata"],
        &[
            "status",
            "statusLock",
            "title",
            "titleLock",
            "titleSort",
            "titleSortLock",
            "summary",
            "summaryLock",
            "readingDirection",
            "readingDirectionLock",
            "publisher",
            "publisherLock",
            "ageRating",
            "ageRatingLock",
            "language",
            "languageLock",
            "genres",
            "genresLock",
            "tags",
            "tagsLock",
            "totalBookCount",
            "totalBookCountLock",
            "sharingLabels",
            "sharingLabelsLock",
            "links",
            "linksLock",
            "alternateTitles",
            "alternateTitlesLock",
            "created",
            "lastModified",
            "type",
        ],
    );
    assert_keys(
        &series["booksMetadata"],
        &["authors", "notableEntities", "tags", "releaseDate", "summary", "summaryNumber", "created", "lastModified"],
    );

    let book = get_json(&r, &format!("/api/v1/books/{}", book_id(&r, &koi_id, "0001").await)).await;
    assert_keys(
        &book,
        &[
            "id",
            "seriesId",
            "seriesTitle",
            "libraryId",
            "name",
            "url",
            "number",
            "created",
            "lastModified",
            "fileLastModified",
            "sizeBytes",
            "size",
            "media",
            "metadata",
            "readProgress",
            "deleted",
            "fileHash",
            "oneshot",
        ],
    );
    assert_keys(
        &book["media"],
        &["status", "mediaType", "pagesCount", "comment", "epubDivinaCompatible", "epubIsKepub", "mediaProfile"],
    );
    assert_keys(
        &book["metadata"],
        &[
            "title",
            "titleLock",
            "summary",
            "summaryLock",
            "number",
            "numberLock",
            "numberSort",
            "numberSortLock",
            "releaseDate",
            "releaseDateLock",
            "authors",
            "authorsLock",
            "notableEntities",
            "notableEntitiesLock",
            "tags",
            "tagsLock",
            "isbn",
            "isbnLock",
            "links",
            "linksLock",
            "created",
            "lastModified",
        ],
    );

    let pages = get_json(&r, &format!("/api/v1/books/{}/pages", book["id"].as_str().unwrap())).await;
    assert_keys(&pages[0], &["number", "fileName", "mediaType", "width", "height", "sizeBytes", "size"]);

    for doc in [&libraries, &page, &series, &book, &pages] {
        check_timestamps(doc);
    }

    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test(flavor = "multi_thread")]
async fn golden_responses() {
    let (tmp, _app, r) = fixture("golden");
    let koi = series_id(&r, "Neon Koi").await;
    let broken = series_id(&r, "Broken").await;
    let first = book_id(&r, &koi, "0001").await;

    check_golden(&r, "libraries", "/api/v1/libraries").await;
    check_golden(&r, "series", "/api/v1/series?sort=metadata.titleSort,asc").await;
    check_golden(&r, "series-koi", &format!("/api/v1/series/{koi}")).await;
    check_golden(&r, "series-koi-books", &format!("/api/v1/series/{koi}/books?sort=metadata.numberSort,asc")).await;
    check_golden(&r, "book-0001-pages", &format!("/api/v1/books/{first}/pages")).await;
    check_golden(&r, "series-broken-books", &format!("/api/v1/series/{broken}/books")).await;

    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test(flavor = "multi_thread")]
async fn metadata_values() {
    let (tmp, _app, r) = fixture("values");
    let list = get_json(&r, "/api/v1/series").await;
    assert_eq!(list["content"].as_array().unwrap().len(), 3);
    assert_eq!(list["totalElements"], 3);

    let koi = find_series(&list, "Neon Koi");
    let meta = &koi["metadata"];
    assert_eq!(meta["status"], "ENDED");
    assert_eq!(meta["readingDirection"], "WEBTOON");
    assert_eq!(meta["type"], "manhwa");
    assert_eq!(meta["ageRating"], 16);
    assert_eq!(meta["alternateTitles"][0]["title"], "네온 잉어");
    assert_eq!(meta["links"][0], json!({"label": "my-shelf", "url": "https://example.org/s"}));
    assert_eq!(koi["booksCount"], 3);
    assert_eq!(koi["booksMetadata"]["releaseDate"], "2018-01-01");
    let authors = koi["booksMetadata"]["authors"].as_array().unwrap();
    assert!(authors.contains(&json!({"name": "Mira Okafor", "role": "writer"})));
    assert!(authors.contains(&json!({"name": "Tomas Reyes", "role": "penciller"})));

    let koi_id = koi["id"].as_str().unwrap();
    let books = get_json(&r, &format!("/api/v1/series/{koi_id}/books?sort=metadata.numberSort,asc")).await;
    let items = books["content"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    let numbers: Vec<&str> = items.iter().map(|b| b["metadata"]["number"].as_str().unwrap()).collect();
    assert_eq!(numbers, ["1", "2", "10.5"]);
    let sorts: Vec<f64> = items.iter().map(|b| b["metadata"]["numberSort"].as_f64().unwrap()).collect();
    assert_eq!(sorts, [1.0, 2.0, 10.5]);
    let positions: Vec<u64> = items.iter().map(|b| b["number"].as_u64().unwrap()).collect();
    assert_eq!(positions, [1, 2, 3]);

    let desc = get_json(&r, &format!("/api/v1/series/{koi_id}/books?sort=metadata.numberSort,desc")).await;
    let mut desc_ids: Vec<&str> =
        desc["content"].as_array().unwrap().iter().map(|b| b["id"].as_str().unwrap()).collect();
    desc_ids.reverse();
    let asc_ids: Vec<&str> = items.iter().map(|b| b["id"].as_str().unwrap()).collect();
    assert_eq!(desc_ids, asc_ids);

    let first = items.iter().find(|b| b["name"] == "0001").unwrap();
    assert_eq!(first["metadata"]["title"], "Ch 1");
    assert_eq!(first["metadata"]["releaseDate"], "2018-03-04");
    assert_eq!(first["media"]["pagesCount"], 3);

    let hedgehog = find_series(&list, "Ёжик в тумане");
    assert_eq!(hedgehog["metadata"]["title"], "Ёжик в тумане");
    assert_eq!(hedgehog["metadata"]["readingDirection"], "");
    assert!(hedgehog["metadata"]["type"].is_null());

    let broken = find_series(&list, "Broken");
    let broken_books = get_json(&r, &format!("/api/v1/series/{}/books", broken["id"].as_str().unwrap())).await;
    let broken_items = broken_books["content"].as_array().unwrap();
    assert_eq!(broken_items.len(), 1);
    assert_eq!(broken_items[0]["media"]["status"], "ERROR");
    assert_eq!(broken_items[0]["media"]["pagesCount"], 0);

    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test(flavor = "multi_thread")]
async fn pagination_edges() {
    let (tmp, _app, r) = fixture("pagination");

    for page in 0..3u32 {
        let v = get_json(&r, &format!("/api/v1/series?size=1&page={page}")).await;
        assert_eq!(v["content"].as_array().unwrap().len(), 1, "page {page}");
        assert_eq!(v["first"], page == 0, "page {page}");
        assert_eq!(v["last"], page == 2, "page {page}");
        assert_eq!(v["totalPages"], 3);
        assert_eq!(v["totalElements"], 3);
    }

    let past = get_json(&r, "/api/v1/series?page=5&size=1").await;
    assert!(past["content"].as_array().unwrap().is_empty());
    assert_eq!(past["empty"], true);
    assert_eq!(past["totalElements"], 3);

    let zero = get_json(&r, "/api/v1/series?size=0").await;
    assert_eq!(zero["size"], 20);

    let negative = get_json(&r, "/api/v1/series?page=-1").await;
    assert_eq!(negative["number"], 0);

    let unpaged = get_json(&r, "/api/v1/series?unpaged=true").await;
    assert_eq!(unpaged["content"].as_array().unwrap().len(), 3);

    let hedgehog = get_json(&r, "/api/v1/series?search=%D0%81%D0%96%D0%98%D0%9A").await;
    let names: Vec<&str> =
        hedgehog["content"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Ёжик в тумане"]);

    let koi = get_json(&r, "/api/v1/series?search=%EC%9E%89%EC%96%B4").await;
    let names: Vec<&str> = koi["content"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Neon Koi"]);

    let none = get_json(&r, "/api/v1/series?search=zzz").await;
    assert_eq!(none["content"].as_array().unwrap().len(), 0);
    assert_eq!(none["totalElements"], 0);

    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test(flavor = "multi_thread")]
async fn sorting_variants() {
    let (tmp, _app, r) = fixture("sorting");

    for sort in ["created,desc", "lastModified,desc", "createdDate,desc"] {
        let v = get_json(&r, &format!("/api/v1/series?sort={sort}")).await;
        assert_eq!(v["content"].as_array().unwrap().len(), 3, "{sort}");
    }

    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test(flavor = "multi_thread")]
async fn page_bytes_and_caching() {
    let (tmp, _app, r) = fixture("pages");
    let koi = series_id(&r, "Neon Koi").await;
    let first = book_id(&r, &koi, "0001").await;

    let uri = format!("/api/v1/books/{first}/pages/1");
    let (status, headers, body) = call(r.clone(), Method::GET, &uri, auth()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(header::CONTENT_TYPE).unwrap(), "image/png");
    assert_eq!(body.as_ref(), png(3, 4).as_slice());
    let etag = headers.get(header::ETAG).unwrap().to_str().unwrap().to_string();

    let mut conditional = auth();
    conditional.insert(header::IF_NONE_MATCH, etag.parse().unwrap());
    let (status, _, body) = call(r.clone(), Method::GET, &uri, conditional).await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    assert!(body.is_empty());

    let deflated = book_id(&r, &koi, "0010.5").await;
    let (status, _, body) = call(r.clone(), Method::GET, &format!("/api/v1/books/{deflated}/pages/1"), auth()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.as_ref(), png(4, 4).as_slice());

    for n in ["0", "99"] {
        let (status, _, _) = call(r.clone(), Method::GET, &format!("/api/v1/books/{first}/pages/{n}"), auth()).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "page {n}");
    }
    let (status, _, _) = call(r.clone(), Method::GET, &format!("/api/v1/books/{first}/pages/abc"), auth()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test(flavor = "multi_thread")]
async fn thumbnails_are_cached_jpegs() {
    let (tmp, _app, r) = fixture("thumbnail");
    let koi = series_id(&r, "Neon Koi").await;
    let broken = series_id(&r, "Broken").await;

    let uri = format!("/api/v1/series/{koi}/thumbnail");
    let (status, headers, body) = call(r.clone(), Method::GET, &uri, auth()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(header::CONTENT_TYPE).unwrap(), "image/jpeg");
    assert!(headers.get(header::CACHE_CONTROL).unwrap().to_str().unwrap().contains("must-revalidate"));
    assert_eq!(&body[..2], [0xFF, 0xD8]);
    let etag = headers.get(header::ETAG).unwrap().to_str().unwrap().to_string();

    let mut conditional = auth();
    conditional.insert(header::IF_NONE_MATCH, etag.parse().unwrap());
    let (status, _, body) = call(r.clone(), Method::GET, &uri, conditional).await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    assert!(body.is_empty());

    let (status, _, _) = call(r.clone(), Method::GET, &format!("/api/v1/series/{broken}/thumbnail"), auth()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test(flavor = "multi_thread")]
async fn not_found_and_traversal() {
    let (tmp, _app, r) = fixture("traversal");

    let uris = [
        "/api/v1/series/nope",
        "/api/v1/series/nope/thumbnail",
        "/api/v1/books/nope",
        "/api/v1/books/nope/pages",
        "/api/v1/books/nope/pages/1",
        "/api/v1/books/..%2F..%2Fetc%2Fpasswd/pages/1",
        "/api/v1/series/..%2F..%2F/thumbnail",
        "/api/v1/books/%2e%2e/pages",
        "/api/v1/unknown",
    ];
    for uri in uris {
        let (status, _, _) = call(r.clone(), Method::GET, uri, auth()).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
    }

    let (status, _, _) = call(r.clone(), Method::POST, "/api/v1/libraries/nope/scan", auth()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _, _) = call(r.clone(), Method::POST, "/api/v1/libraries/lib1/scan", auth()).await;
    assert_eq!(status, StatusCode::ACCEPTED);

    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test(flavor = "multi_thread")]
async fn incremental_scan() {
    let (tmp, app, r) = fixture("incremental");
    let db = tmp.join("data/tanaki.db");
    let lib = app.lib.clone();
    let koi = series_id(&r, "Neon Koi").await;

    let mut writer = open_writer(&db).unwrap();
    let again = scan_library(&lib, &mut writer, &db).unwrap();
    assert_eq!(again.rebuilt, 0);

    let rewrite = cbz(&[("x.png", png(6, 6)), ("y.png", png(7, 7))], false);
    fs::write(lib.root.join("Neon Koi/0002.cbz"), rewrite).unwrap();
    let changed = scan_library(&lib, &mut writer, &db).unwrap();
    assert_eq!(changed.rebuilt, 1);
    assert_eq!(changed.books_parsed, 1);

    let book = book_id(&r, &koi, "0002").await;
    let pages = get_json(&r, &format!("/api/v1/books/{book}/pages")).await;
    assert_eq!(pages.as_array().unwrap().len(), 2);

    fs::remove_dir_all(lib.root.join("Broken")).unwrap();
    let pruned = scan_library(&lib, &mut writer, &db).unwrap();
    assert_eq!(pruned.removed, 1);

    assert_eq!(series_id(&r, "Neon Koi").await, koi);

    let db2 = tmp.join("data2/tanaki.db");
    fs::create_dir_all(db2.parent().unwrap()).unwrap();
    let mut fresh = open_writer(&db2).unwrap();
    scan_library(&lib, &mut fresh, &db2).unwrap();
    let fresh_id: String =
        fresh.query_row("SELECT id FROM series WHERE dir = ?1", ["Neon Koi"], |row| row.get(0)).unwrap();
    assert_eq!(fresh_id, koi);

    let _ = fs::remove_dir_all(&tmp);
}

async fn books(r: &Router, series: &str) -> Vec<Value> {
    let list = get_json(r, &format!("/api/v1/series/{series}/books?sort=metadata.numberSort,asc&unpaged=true")).await;
    list["content"].as_array().unwrap().clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn renames_keep_ids_and_created() {
    let (tmp, app, r) = fixture("rename");
    let db = tmp.join("data/tanaki.db");
    let root = app.lib.root.clone();
    let koi = series_id(&r, "Neon Koi").await;
    let before = books(&r, &koi).await;
    let ch2 = before.iter().find(|b| b["name"] == "0002").unwrap().clone();

    // series.json has a source, so the folder name is not part of the ID.
    fs::rename(root.join("Neon Koi"), root.join("Neon Koi (2018)")).unwrap();
    fs::rename(root.join("Neon Koi (2018)/0002.cbz"), root.join("Neon Koi (2018)/Chapter 2.cbz")).unwrap();
    let mut writer = open_writer(&db).unwrap();
    scan_library(&app.lib, &mut writer, &db).unwrap();

    assert_eq!(series_id(&r, "Neon Koi (2018)").await, koi);
    let after = books(&r, &koi).await;
    assert_eq!(after.len(), before.len());
    let renamed = after.iter().find(|b| b["name"] == "Chapter 2").unwrap();
    assert_eq!(renamed["id"], ch2["id"]);
    assert_eq!(renamed["created"], ch2["created"]);
    let ids = |v: &[Value]| v.iter().map(|b| b["id"].as_str().unwrap().to_string()).collect::<BTreeSet<_>>();
    assert_eq!(ids(&after), ids(&before));
    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test(flavor = "multi_thread")]
async fn unnumbered_books_sort_after_numbered_ones() {
    let (tmp, app, r) = fixture("unnumbered");
    let db = tmp.join("data/tanaki.db");
    fs::write(app.lib.root.join("Neon Koi/Extra.cbz"), cbz(&[("e.png", png(2, 2))], false)).unwrap();
    let mut writer = open_writer(&db).unwrap();
    scan_library(&app.lib, &mut writer, &db).unwrap();

    let koi = series_id(&r, "Neon Koi").await;
    let list = books(&r, &koi).await;
    let numbers: Vec<(String, f64)> = list
        .iter()
        .map(|b| (b["name"].as_str().unwrap().into(), b["metadata"]["numberSort"].as_f64().unwrap()))
        .collect();
    let want = [("0001", 1.0), ("0002", 2.0), ("0010.5", 10.5), ("Extra", 11.0)];
    assert_eq!(numbers, want.map(|(n, x)| (n.to_string(), x)));
    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test(flavor = "multi_thread")]
async fn vanished_library_keeps_the_index() {
    let (tmp, app, r) = fixture("vanished");
    let db = tmp.join("data/tanaki.db");
    let before = get_json(&r, "/api/v1/series").await["totalElements"].clone();
    let away = tmp.join("away");
    fs::create_dir_all(&away).unwrap();
    for entry in fs::read_dir(&app.lib.root).unwrap() {
        let entry = entry.unwrap();
        fs::rename(entry.path(), away.join(entry.file_name())).unwrap();
    }
    // An unmounted disk looks like this, plus lost+found on ext4.
    fs::create_dir(app.lib.root.join("lost+found")).unwrap();
    let mut writer = open_writer(&db).unwrap();
    assert!(scan_library(&app.lib, &mut writer, &db).is_err());
    assert_eq!(get_json(&r, "/api/v1/series").await["totalElements"], before);
    let _ = fs::remove_dir_all(&tmp);
}

fn bad(password: &str) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(header::AUTHORIZATION, format!("Basic {}", base64(format!("u:{password}").as_bytes())).parse().unwrap());
    h
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_logins_lock_out_the_client() {
    let (tmp, _app, r) = fixture("lockout");
    // Asking without credentials is the normal challenge round-trip and does not count.
    for _ in 0..20 {
        let (status, _, _) = call(r.clone(), Method::GET, "/api/v1/libraries", HeaderMap::new()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let (status, _, _) = call(r.clone(), Method::GET, "/api/v1/libraries", auth()).await;
    assert_eq!(status, StatusCode::OK);
    for i in 0..10 {
        let (status, _, _) = call(r.clone(), Method::GET, "/api/v1/libraries", bad(&format!("guess{i}"))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let (status, headers, _) = call(r.clone(), Method::GET, "/api/v1/libraries", auth()).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let retry: u64 = headers[header::RETRY_AFTER].to_str().unwrap().parse().unwrap();
    assert!((1..=61).contains(&retry), "{retry}");
    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_old_saved_password_does_not_lock_out_the_client() {
    let (tmp, _app, r) = fixture("stale");
    // A device with an old password repeats it on every request: it counts once.
    for _ in 0..30 {
        let (status, _, _) = call(r.clone(), Method::GET, "/api/v1/libraries", bad("old")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let (status, _, _) = call(r.clone(), Method::GET, "/api/v1/libraries", auth()).await;
    assert_eq!(status, StatusCode::OK);
    // Repeats do not use up the guesses either: 30 × "old" and 8 others are 9 different ones.
    for _ in 0..30 {
        call(r.clone(), Method::GET, "/api/v1/libraries", bad("old")).await;
    }
    for i in 0..8 {
        let (status, _, _) = call(r.clone(), Method::GET, "/api/v1/libraries", bad(&format!("guess{i}"))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let (status, _, _) = call(r.clone(), Method::GET, "/api/v1/libraries", auth()).await;
    assert_eq!(status, StatusCode::OK);
    // The old password still counts once: with 9 others it makes the tenth different one.
    for i in 0..9 {
        call(r.clone(), Method::GET, "/api/v1/libraries", bad(&format!("guess{i}"))).await;
    }
    call(r.clone(), Method::GET, "/api/v1/libraries", bad("old")).await;
    let (status, _, _) = call(r.clone(), Method::GET, "/api/v1/libraries", auth()).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test(flavor = "multi_thread")]
async fn serves_over_tcp_and_shuts_down() {
    use std::io::Read as _;
    let (tmp, _app, r) = fixture("tcp");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(tanaki::api::serve(listener, r, async {
        let _ = stopped.await;
    }));
    let req = format!("GET /api/v1/libraries HTTP/1.0\r\nAuthorization: Basic {}\r\n\r\n", base64(b"u:p"));
    let out = tokio::task::spawn_blocking(move || {
        let mut s = std::net::TcpStream::connect(addr).unwrap();
        s.write_all(req.as_bytes()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    })
    .await
    .unwrap();
    assert!(out.starts_with("HTTP/1.0 200"), "{out}");
    assert!(out.contains("\"id\":\"lib1\""), "{out}");
    stop.send(()).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), server).await.unwrap().unwrap().unwrap();
    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test(flavor = "multi_thread")]
async fn file_changes_trigger_a_rescan() {
    use std::time::{Duration, Instant};
    let (tmp, app, r) = fixture("watch");
    let ms = Duration::from_millis;
    let _watcher = tanaki::watch::watch(&app.lib.root, app.scanner.clone(), ms(200), ms(1000)).unwrap();
    let dir = app.lib.root.join("New Series");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("0001.cbz"), cbz(&[("p.png", png(2, 2))], false)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let list = get_json(&r, "/api/v1/series").await;
        if list["content"].as_array().unwrap().iter().any(|s| s["name"] == "New Series") {
            break;
        }
        assert!(Instant::now() < deadline, "watcher did not rescan");
        tokio::time::sleep(ms(100)).await;
    }
    let _ = fs::remove_dir_all(&tmp);
}
